//! CPUI port of `src/components/ProjectScriptsSurface.tsx` (issue #939)
//! — `projects.scripts` slice, mounted through
//! `ProjectScriptsSurfaceFixture`.
//!
//! The real surface fetches capability/projects/scripts/runs/logs
//! through `plugin_call` in effects; the fixture injects every slot as
//! props, so this port reads the same fixture props directly — the
//! CPUI leg has no bridge/plugin store yet (#940). Selection, repo
//! pick and shell keep local toggle state on the Web fixture; the
//! static mount renders the seeded selection only (recorded diff).
//!
//! Approximations (recorded): `DialogPanel` = `p-6 space-y-4` padded
//! column; `grid sm:grid-cols-2` = two `Sizing::FILL` columns with the
//! right column's `border-l`/`pl-4` as a 1px hairline + 16px inset;
//! `<pre>` log/command blocks wrap via normal text layout (`max-h`
//! scroll clamps unexercised); `toLocaleString` timestamps keep
//! timestamps null → `—` on both legs; Select popups stay closed;
//! Tooltip popups stay closed (AutoFlags/repo root render trigger
//! text only); `tabular-nums` flattens; `text-2xs` = 11px.

use cpui::accesskit::Role;
use cpui::{Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

use super::badge;
use super::button;
use super::overlay::{surface, text};

// ------------------------------------------------------------------
// prop helpers / fixture model
// ------------------------------------------------------------------

fn jget<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key)
}

fn jstr<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

fn jbool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn jarr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(|x| {
        if x.is_null() {
            None
        } else {
            x.as_str().map(str::to_string)
        }
    })
}

fn opt_i64(v: Option<&Value>) -> Option<i64> {
    v.and_then(Value::as_i64)
}

/// Capability probe tri-state: absent key → `undefined` (probing),
/// explicit null → boundary unavailable, object → ready.
enum Cap {
    Probing,
    Unavailable,
    Ready {
        commands: Vec<String>,
        mutation_commands: Vec<String>,
    },
}

impl Cap {
    /// `supports(cap, command)` — top-level command words.
    fn supports(&self, command: &str) -> Option<bool> {
        match self {
            Cap::Probing => None,
            Cap::Unavailable => Some(false),
            Cap::Ready { commands, .. } => Some(commands.iter().any(|c| c == command)),
        }
    }
    /// `supportsMutation(cap, "scripts run")` — command+subcommand pairs.
    fn supports_mutation(&self, entry: &str) -> Option<bool> {
        match self {
            Cap::Probing => None,
            Cap::Unavailable => Some(false),
            Cap::Ready {
                mutation_commands, ..
            } => Some(mutation_commands.iter().any(|c| c == entry)),
        }
    }
}

#[derive(Clone)]
struct Project {
    id: String,
    title: String,
    repos: Vec<String>,
    pinned: bool,
}

struct ProjectsSlot {
    result: Option<Vec<Project>>,
    loading: bool,
    error: Option<String>,
}

#[derive(Clone)]
struct Script {
    name: String,
    command: String,
    source: String,
    run_on_worktree_create: bool,
    run_on_settle: bool,
    stop_on_settle: bool,
    async_run: bool,
}

struct ScriptsSlot {
    result: Option<Vec<Script>>,
    loading: bool,
    error: Option<String>,
}

#[derive(Clone)]
struct ScriptRun {
    run_id: String,
    /// `script.name ?? script.id ?? run_id` fallback chain resolved
    /// per use site — kept as parts.
    script_name: Option<String>,
    script_id: Option<String>,
    result: String,
    exit_code: Option<i64>,
    repo_root: Option<String>,
    cwd: Option<String>,
    started_at: Option<String>,
    finished_at: Option<String>,
    stop_requested_at: Option<String>,
    shell_family: Option<String>,
    shell_source: Option<String>,
    host: Option<String>,
    session_key: Option<String>,
    command_line: Option<String>,
    error: Option<String>,
}

struct RunsSlot {
    runs: Option<Vec<ScriptRun>>,
    loading: bool,
    error: Option<String>,
}

struct LogsSlot {
    /// `ScriptLogsResult.log` — null/empty both render the
    /// "No log captured" line.
    log: Option<String>,
    loading: bool,
    error: Option<String>,
}

struct Model {
    cap: Cap,
    projects: ProjectsSlot,
    /// Fixture-resolved selection (auto-first / explicit / none).
    selected_project: Option<Project>,
    repo_root: Option<String>,
    shell: String,
    scripts: ScriptsSlot,
    busy_name: Option<String>,
    runs: RunsSlot,
    selected_run: Option<ScriptRun>,
    run_logs: LogsSlot,
    stop_busy: bool,
}

fn parse_run(v: &Value) -> ScriptRun {
    let script = jget(v, "script");
    let repo = jget(v, "repo");
    ScriptRun {
        run_id: jstr(v, "run_id").unwrap_or("").to_string(),
        script_name: script.and_then(|s| jstr(s, "name")).map(str::to_string),
        script_id: script.and_then(|s| jstr(s, "id")).map(str::to_string),
        result: jstr(v, "result").unwrap_or("unknown").to_string(),
        exit_code: opt_i64(jget(v, "exit_code")),
        repo_root: repo.and_then(|r| jstr(r, "root")).map(str::to_string),
        cwd: opt_str(jget(v, "cwd")),
        started_at: opt_str(jget(v, "started_at")),
        finished_at: opt_str(jget(v, "finished_at")),
        stop_requested_at: opt_str(jget(v, "stop_requested_at")),
        shell_family: opt_str(jget(v, "shell_family")),
        shell_source: opt_str(jget(v, "shell_source")),
        host: opt_str(jget(v, "host")),
        session_key: opt_str(jget(v, "session_key")),
        command_line: opt_str(jget(v, "command_line")),
        error: opt_str(jget(v, "error")),
    }
}

fn parse_model(props: &Value) -> Model {
    let cap = match jget(props, "cap") {
        None => Cap::Probing,
        Some(v) if v.is_null() => Cap::Unavailable,
        Some(v) => Cap::Ready {
            commands: jarr(v, "commands")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            mutation_commands: jarr(v, "mutationCommands")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        },
    };

    // projects slot
    let projects_slot = jget(props, "projects").cloned().unwrap_or(Value::Null);
    let projects_result = jget(&projects_slot, "result")
        .filter(|v| !v.is_null())
        .map(|v| {
            jarr(v, "projects")
                .iter()
                .map(|p| {
                    let id = jstr(p, "id").unwrap_or("").to_string();
                    Project {
                        id: id.clone(),
                        title: jstr(p, "title").unwrap_or(&id).to_string(),
                        repos: jarr(p, "repos")
                            .iter()
                            .filter_map(|r| jstr(r, "root").map(str::to_string))
                            .collect(),
                        pinned: jbool(p, "pinned"),
                    }
                })
                .collect::<Vec<_>>()
        });
    let projects = ProjectsSlot {
        result: projects_result.clone(),
        loading: jbool(&projects_slot, "loading"),
        error: opt_str(jget(&projects_slot, "error")),
    };

    // Fixture selection rules (ProjectScriptsSurfaceFixture):
    // absent key → first project; explicit null → none; string → that id.
    let first_id = projects
        .result
        .as_ref()
        .and_then(|ps| ps.first())
        .map(|p| p.id.clone());
    let selected_id = match jget(props, "selectedProjectId") {
        None => first_id,
        Some(v) if v.is_null() => None,
        Some(v) => v.as_str().map(str::to_string),
    };
    let selected_project = projects
        .result
        .as_ref()
        .and_then(|ps| ps.iter().find(|p| Some(&p.id) == selected_id.as_ref()))
        .map(|p| Project {
            id: p.id.clone(),
            title: p.title.clone(),
            repos: p.repos.clone(),
            pinned: p.pinned,
        });

    // repoRoot: absent → first member root; explicit (incl. null) honored.
    let repo_root = match jget(props, "repoRoot") {
        None => selected_project
            .as_ref()
            .and_then(|p| p.repos.first().cloned()),
        Some(v) => opt_str(Some(v)),
    };
    let shell = jstr(props, "shell").unwrap_or("auto").to_string();

    // scripts slot
    let scripts_slot = jget(props, "scripts").cloned().unwrap_or(Value::Null);
    let scripts = ScriptsSlot {
        result: jget(&scripts_slot, "result")
            .filter(|v| !v.is_null())
            .map(|v| {
                jarr(v, "scripts")
                    .iter()
                    .map(|s| Script {
                        name: jstr(s, "name").unwrap_or("").to_string(),
                        command: jstr(s, "command").unwrap_or("").to_string(),
                        source: jstr(s, "source").unwrap_or("").to_string(),
                        run_on_worktree_create: jbool(s, "runOnWorktreeCreate"),
                        run_on_settle: jbool(s, "runOnSettle"),
                        stop_on_settle: jbool(s, "stopOnSettle"),
                        async_run: jbool(s, "asyncRun"),
                    })
                    .collect()
            }),
        loading: jbool(&scripts_slot, "loading"),
        error: opt_str(jget(&scripts_slot, "error")),
    };
    let busy_name = jget(props, "scripts").and_then(|s| opt_str(jget(s, "busyName")));

    // runs slot — `{runs: ScriptRun[] | null, loading, error}`; the
    // array sits directly under `runs` (no `result` wrapper).
    let runs_slot = jget(props, "runs").cloned().unwrap_or(Value::Null);
    let runs_vec: Option<Vec<ScriptRun>> =
        jget(&runs_slot, "runs").filter(|v| !v.is_null()).map(|v| {
            v.as_array()
                .map(|a| a.iter().map(parse_run).collect())
                .unwrap_or_default()
        });
    let runs = RunsSlot {
        runs: runs_vec.clone(),
        loading: jbool(&runs_slot, "loading"),
        error: opt_str(jget(&runs_slot, "error")),
    };

    // selected run: explicit selectedRunId resolved against the runs list
    // (Web `runs?.find(r => r.run_id === selectedRunId)`).
    let selected_run_id = match jget(props, "selectedRunId") {
        Some(v) if !v.is_null() => v.as_str().map(str::to_string),
        _ => None,
    };
    let selected_run = selected_run_id.and_then(|id| {
        runs_vec
            .as_ref()
            .and_then(|rs| rs.iter().find(|r| r.run_id == id))
            .map(|r| ScriptRun {
                run_id: r.run_id.clone(),
                script_name: r.script_name.clone(),
                script_id: r.script_id.clone(),
                result: r.result.clone(),
                exit_code: r.exit_code,
                repo_root: r.repo_root.clone(),
                cwd: r.cwd.clone(),
                started_at: r.started_at.clone(),
                finished_at: r.finished_at.clone(),
                stop_requested_at: r.stop_requested_at.clone(),
                shell_family: r.shell_family.clone(),
                shell_source: r.shell_source.clone(),
                host: r.host.clone(),
                session_key: r.session_key.clone(),
                command_line: r.command_line.clone(),
                error: r.error.clone(),
            })
    });

    // logs slot
    let logs_slot = jget(props, "runLogs").cloned().unwrap_or(Value::Null);
    let run_logs = LogsSlot {
        log: jget(&logs_slot, "result")
            .filter(|v| !v.is_null())
            .and_then(|r| opt_str(jget(r, "log"))),
        loading: jbool(&logs_slot, "loading"),
        error: opt_str(jget(&logs_slot, "error")),
    };

    Model {
        cap,
        projects,
        selected_project,
        repo_root,
        shell,
        scripts,
        busy_name,
        runs,
        selected_run,
        run_logs,
        stop_busy: jbool(props, "stopBusy"),
    }
}

// ------------------------------------------------------------------
// label maps / helpers (verbatim from the TSX)
// ------------------------------------------------------------------

const UNSUPPORTED_TEXT: &str = "not supported by this plugin version";

fn script_source_label(source: &str) -> &str {
    match source {
        "override" => "override",
        "env-default" => "env default",
        "t3.json" => "t3.json",
        "builtin" => "builtin",
        other => other,
    }
}

fn shell_source_label(source: &str) -> &str {
    match source {
        "flag" => "explicit (--shell)",
        "process_info" => "detected from pane",
        "host_default" => "host default (auto-detected)",
        other => other,
    }
}

/// `resultStatus` → StatusBadge status (verbatim).
fn result_status(result: &str) -> &'static str {
    match result {
        "success" => "ok",
        "failed" => "error",
        "running" | "stopping" | "stop_unconfirmed" => "warning",
        _ => "neutral",
    }
}

/// `isActiveScriptRunResult` — the v2 reconcilable set.
fn is_active_result(result: &str) -> bool {
    matches!(result, "running" | "stopping" | "stop_unconfirmed")
}

/// Web `formatTime` — null → `—`; `toLocaleString` has no CPUI
/// analogue and fixtures keep timestamps null. ISO-slice fallback is
/// the recorded approximation (same as automations/conversations).
fn format_time(iso: Option<&str>) -> String {
    let Some(iso) = iso else {
        return "—".to_string();
    };
    let b = iso.as_bytes();
    if b.len() >= 16
        && b[4] == b'-'
        && b[7] == b'-'
        && (b[10] == b'T' || b[10] == b' ')
        && b[13] == b':'
    {
        return format!("{} {}", &iso[..10], &iso[11..16]);
    }
    iso.to_string()
}

fn run_display_name(run: &ScriptRun) -> String {
    run.script_name
        .clone()
        .or_else(|| run.script_id.clone())
        .unwrap_or_else(|| run.run_id.clone())
}

// ------------------------------------------------------------------
// painters (same conventions as projects_surface.rs / surface.rs)
// ------------------------------------------------------------------

fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 12.0, cx.tokens.muted_foreground);
}

fn fg_text(ui: &mut Ui<'_>, s: &str, size: f32, medium: bool, cx: &MountCx) {
    ui.column()
        .min_h(super::overlay::type_line_height(size))
        .justify_center()
        .children(|ui| {
            let mut el = ui
                .text(s.to_string())
                .text_size(size)
                .text_color(cx.tokens.foreground);
            if medium {
                el = el.font_medium();
            }
            drop(el);
        });
}

/// Single-line truncating styled run — the Web `truncate` spans
/// (name/command/id lines). Wrapped in the Tailwind line box.
fn styled_text(ui: &mut Ui<'_>, s: &str, size: f32, color: cpui::Color, medium: bool, mono: bool) {
    ui.column()
        .min_h(super::overlay::type_line_height(size))
        .justify_center()
        .children(|ui| {
            let mut el = ui
                .text(s.to_string())
                .text_size(size)
                .text_color(color)
                .truncate();
            if medium {
                el = el.font_medium();
            }
            if mono {
                el = el.mono();
            }
            drop(el);
        });
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

/// `SurfacePanelHeader` title — `h2.text-sm.font-medium` (14px/20px).
fn panel_heading(ui: &mut Ui<'_>, title: &str, cx: &MountCx) {
    surface(ui, Role::Heading, title, true, false, |ui| {
        ui.row().w_fill().h(20.0).items_center().children(|ui| {
            fg_text(ui, title, 14.0, true, cx);
        });
    });
}

/// Section header row: shrink-to-content title column + right-aligned
/// action slot (SurfacePanelHeader actions).
fn section_header(
    ui: &mut Ui<'_>,
    title: &str,
    cx: &mut MountCx,
    actions: impl FnOnce(&mut Ui<'_>, &mut MountCx),
) {
    ui.row()
        .w_fill()
        .items_start()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            ui.column().min_w(0.0).children(|ui| {
                panel_heading(ui, title, cx);
            });
            ui.row()
                .items_center()
                .gap(4.0)
                .children(|ui| actions(ui, cx));
        });
}

/// `SurfaceSection` — `flex flex-col gap-2` (8px) over header + body.
fn section(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    ui.column().w_fill().gap(8.0).children(|ui| build(ui, cx));
}

/// `SurfaceGroup` chrome for opaque single-purpose bodies (capability
/// messages, error/empty rows) — `rounded-xl border border-border/60
/// bg-card/40`. Multi-row groups go through `group_rows` for the
/// divide-y hairlines.
fn group(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    let border = cx.tokens.border.alpha(0.6);
    let card = cx.tokens.card.alpha(0.4);
    ui.column()
        .w_fill()
        .rounded(12.0)
        .border(1.0, border)
        .bg(card)
        .children(|ui| build(ui, cx));
}

/// `SurfaceGroup` with explicit row list — emits divide-y hairlines
/// (`divide-border/50`) between rows when `divided`.
fn group_rows<F>(ui: &mut Ui<'_>, divided: bool, count: usize, cx: &mut MountCx, mut row: F)
where
    F: FnMut(&mut Ui<'_>, &mut MountCx, usize),
{
    let border = cx.tokens.border.alpha(0.6);
    let card = cx.tokens.card.alpha(0.4);
    ui.column()
        .w_fill()
        .rounded(12.0)
        .border(1.0, border)
        .bg(card)
        .children(|ui| {
            for i in 0..count {
                if divided && i > 0 {
                    hairline(ui, cx);
                }
                row(ui, cx, i);
            }
        });
}

fn hairline(ui: &mut Ui<'_>, cx: &MountCx) {
    ui.row()
        .w_fill()
        .h(1.0)
        .bg(cx.tokens.border.alpha(0.5))
        .children(|_| {});
}

/// `SurfaceRow` — `px-3 py-2.5 sm:px-4` (px16 py10) title/description
/// header over children.
fn surface_row(ui: &mut Ui<'_>, title: Option<&str>, desc: Option<&str>, cx: &mut MountCx) {
    ui.column()
        .w_fill()
        .px(16.0)
        .py(10.0)
        .gap(2.0)
        .children(|ui| {
            if let Some(t) = title {
                surface(ui, Role::Heading, t, true, false, |ui| {
                    ui.row().w_fill().h(20.0).items_center().children(|ui| {
                        fg_text(ui, t, 14.0, true, cx);
                    });
                });
            }
            if let Some(d) = desc {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    muted_text(ui, d, cx);
                });
            }
        });
}

/// `SurfaceSkeletonRows` chrome — `SurfaceGroup divided={false}` +
/// `flex flex-col gap-2.5 p-3` with 4 skeleton lines, `role=status`
/// aria "Loading". Reuses the registered component for exact chrome.
fn skeleton_rows(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let node = Node::Component {
        component: "src/components/surfaceLayout.tsx#SurfaceSkeletonRows".to_string(),
        props: Some(json!({})),
        children: vec![],
    };
    render_node(ui, &node, cx, false);
}

/// `SurfaceLoadingRow` — muted `role="status"` line inside a
/// SurfaceRow; text via children.
fn loading_row(ui: &mut Ui<'_>, label: &str, cx: &mut MountCx) {
    let node = Node::Component {
        component: "src/components/surfaceLayout.tsx#SurfaceLoadingRow".to_string(),
        props: Some(json!({})),
        children: vec![Node::Text {
            text: label.to_string(),
        }],
    };
    render_node(ui, &node, cx, false);
}

fn icon_node(refreshing: bool) -> Node {
    Node::Component {
        component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
        props: Some(json!({ "size": "sm", "refreshing": refreshing })),
        children: vec![],
    }
}

/// `Button size="icon-xs" variant="ghost" aria-label=…` with a
/// RefreshIcon child — 24px square at sm, 14px glyph.
fn refresh_button(ui: &mut Ui<'_>, aria: &str, refreshing: bool, cx: &mut MountCx) {
    button::render(
        ui,
        &json!({ "size": "icon-xs", "variant": "ghost", "aria-label": aria }),
        &[icon_node(refreshing)],
        cx,
    );
}

/// Closed `Select` — `Select > SelectTrigger > SelectValue`; the
/// popup stays unmounted on both legs. The Web `SelectTrigger`
/// wrapper drops `aria-label`, so the combobox name falls back to the
/// SelectValue text (the raw value — items are unmounted when closed).
/// `display:flex` makes the trigger fill the label column.
fn select_node(_aria: &str, value: &str) -> Node {
    Node::Component {
        component: "src/components/ui/select.tsx#Select".to_string(),
        props: Some(json!({ "value": value })),
        children: vec![Node::Component {
            component: "src/components/ui/select.tsx#SelectTrigger".to_string(),
            props: Some(json!({ "fill": true })),
            children: vec![Node::Component {
                component: "src/components/ui/select.tsx#SelectValue".to_string(),
                props: Some(json!({})),
                children: vec![Node::Text {
                    text: value.to_string(),
                }],
            }],
        }],
    }
}

/// `label.flex.flex-col.gap-1.text-xs.text-muted-foreground` — muted
/// 12px label line over a select trigger.
fn labeled_select(ui: &mut Ui<'_>, label: &str, node: &Node, cx: &mut MountCx) {
    ui.column().w_fill().gap(4.0).children(|ui| {
        ui.row().h(16.0).items_center().children(|ui| {
            muted_text(ui, label, cx);
        });
        render_node(ui, node, cx, false);
    });
}

// ------------------------------------------------------------------
// capability gate (CapabilityMessage)
// ------------------------------------------------------------------

/// `CapabilityMessage` — cap null → unavailable row; supported null →
/// probing row; supported false → unsupported row; else nothing.
fn capability_message(
    ui: &mut Ui<'_>,
    cap: &Cap,
    supported: Option<bool>,
    command: Option<&str>,
    cx: &mut MountCx,
) {
    match cap {
        Cap::Unavailable => {
            group(ui, cx, |ui, cx| {
                surface_row(
                    ui,
                    Some("Projects plugin unavailable"),
                    Some("Install or enable rebuildup.projects on this host and reopen."),
                    cx,
                );
            });
        }
        Cap::Probing => {
            group(ui, cx, |ui, cx| {
                loading_row(ui, "Checking plugin capabilities…", cx);
            });
        }
        Cap::Ready { .. } => match supported {
            None => {
                group(ui, cx, |ui, cx| {
                    loading_row(ui, "Checking plugin capabilities…", cx);
                });
            }
            Some(false) => {
                let desc = command.map(|c| format!("({c})"));
                group(ui, cx, |ui, cx| {
                    surface_row(ui, Some(UNSUPPORTED_TEXT), desc.as_deref(), cx);
                });
            }
            Some(true) => {}
        },
    }
}

// ------------------------------------------------------------------
// projects column (left)
// ------------------------------------------------------------------

fn project_row(ui: &mut Ui<'_>, project: &Project, selected: bool, cx: &mut MountCx) {
    // `<button class="flex w-full items-center gap-2 px-3 py-2.5
    // sm:px-4 [selected:bg-accent]">` — aria label = textContent:
    // title + "{id} · N repo{s}" + "Pinned".
    let n = project.repos.len();
    let mut label = format!(
        "{}{} · {} repo{}",
        project.title,
        project.id,
        n,
        if n == 1 { "" } else { "s" }
    );
    if project.pinned {
        label.push_str("Pinned");
    }
    let accent = cx.tokens.accent;
    surface(ui, Role::Button, &label, true, false, |ui| {
        let mut row = ui.row().w_fill().items_center().gap(8.0).px(16.0).py(10.0);
        if selected {
            row = row.bg(accent);
        }
        row.children(|ui| {
            ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                ui.row().w_fill().h(20.0).items_center().children(|ui| {
                    fg_text(ui, &project.title, 14.0, true, cx);
                });
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &format!(
                            "{} · {} repo{}",
                            project.id,
                            n,
                            if n == 1 { "" } else { "s" }
                        ),
                        12.0,
                        cx.tokens.muted_foreground,
                        false,
                        true,
                    );
                });
            });
            if project.pinned {
                status_badge(ui, "neutral", "Pinned", cx);
            }
        });
    });
}

fn projects_section_body(
    ui: &mut Ui<'_>,
    model: &Model,
    selected_id: Option<&str>,
    cx: &mut MountCx,
) {
    let supported = model.cap.supports("list");
    let slot = &model.projects;
    if supported == Some(false) {
        group(ui, cx, |ui, cx| {
            surface_row(ui, Some(UNSUPPORTED_TEXT), Some("(list)"), cx);
        });
        return;
    }
    if slot.loading && slot.result.is_none() {
        skeleton_rows(ui, cx);
        return;
    }
    if let Some(err) = &slot.error {
        group(ui, cx, |ui, cx| {
            surface_row(ui, Some("Projects unavailable"), Some(err), cx);
        });
        return;
    }
    let Some(projects) = &slot.result else {
        group(ui, cx, |_, _| {});
        return;
    };
    if projects.is_empty() {
        group(ui, cx, |ui, cx| {
            surface_row(
                ui,
                Some("No projects registered"),
                Some("Register a repo below or discover repos from session panes."),
                cx,
            );
        });
        return;
    }
    // `SurfaceGroup` default divided → hairlines between rows.
    group_rows(ui, true, projects.len(), cx, |ui, cx, i| {
        let p = &projects[i];
        project_row(ui, p, selected_id == Some(p.id.as_str()), cx);
    });
}

fn projects_column(ui: &mut Ui<'_>, model: &Model, selected_id: Option<&str>, cx: &mut MountCx) {
    section(ui, cx, |ui, cx| {
        section_header(ui, "Projects", cx, |ui, cx| {
            refresh_button(ui, "Refresh projects", model.projects.loading, cx);
        });
        projects_section_body(ui, model, selected_id, cx);
    });
}

// ------------------------------------------------------------------
// scripts column (right)
// ------------------------------------------------------------------

fn auto_flags_text(script: &Script) -> Option<String> {
    let mut flags: Vec<&str> = Vec::new();
    if script.run_on_worktree_create {
        flags.push("worktree create");
    }
    if script.run_on_settle {
        flags.push("settle");
    }
    if script.stop_on_settle {
        flags.push("stop on settle");
    }
    if script.async_run {
        flags.push("async");
    }
    if flags.is_empty() {
        None
    } else {
        Some(format!("Auto: {} · not wired", flags.join(", ")))
    }
}

fn script_row(
    ui: &mut Ui<'_>,
    script: &Script,
    project: &Project,
    busy: bool,
    can_run: bool,
    cx: &mut MountCx,
) {
    // `SurfaceRow className="flex items-start gap-2"` — px16 py10 row
    // whose content is a flex row (gap8, items-start).
    ui.column().w_fill().px(16.0).py(10.0).children(|ui| {
        ui.row().w_fill().items_start().gap(8.0).children(|ui| {
            ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                // name row `flex items-center gap-1.5`
                ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                    styled_text(ui, &script.name, 14.0, cx.tokens.foreground, true, false);
                    if !script.source.is_empty() {
                        styled_text(
                            ui,
                            script_source_label(&script.source),
                            11.0,
                            cx.tokens.muted_foreground,
                            false,
                            false,
                        );
                    }
                });
                // command `font-mono text-xs` (12px/16px)
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &script.command,
                        12.0,
                        cx.tokens.muted_foreground,
                        false,
                        true,
                    );
                });
                if let Some(flags) = auto_flags_text(script) {
                    ui.row().w_fill().h(16.0).items_center().children(|ui| {
                        muted_text(ui, &flags, cx);
                    });
                }
            });
            if can_run {
                // `<Button size="xs" variant="secondary"
                // disabled={busy || repos.length === 0}>`
                button::render(
                    ui,
                    &json!({
                        "size": "xs",
                        "variant": "secondary",
                        "disabled": busy || project.repos.is_empty(),
                    }),
                    &[Node::Text {
                        text: if busy {
                            "Running…".to_string()
                        } else {
                            "Run".to_string()
                        },
                    }],
                    cx,
                );
            }
        });
    });
}

fn scripts_pane(ui: &mut Ui<'_>, model: &Model, cx: &mut MountCx) {
    let Some(project) = &model.selected_project else {
        // Right column empty states.
        let empty = model
            .projects
            .result
            .as_ref()
            .map(|ps| ps.is_empty())
            .unwrap_or(false);
        group(ui, cx, |ui, cx| {
            if empty {
                surface_row(ui, Some("No projects registered"), None, cx);
            } else {
                surface_row(ui, Some("Select a project to list its scripts"), None, cx);
            }
        });
        return;
    };

    // `cap === null || supported === null || supported === false` →
    // CapabilityMessage only (ScriptsPane early return).
    let supported = model.cap.supports("scripts");
    if supported != Some(true) {
        capability_message(ui, &model.cap, supported, Some("scripts"), cx);
        return;
    }

    // `flex min-w-0 flex-col gap-3`.
    ui.column().w_fill().min_w(0.0).gap(12.0).children(|ui| {
        // project header row
        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
            ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                ui.row().w_fill().h(20.0).items_center().children(|ui| {
                    fg_text(ui, &project.title, 14.0, true, cx);
                });
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &project.id,
                        12.0,
                        cx.tokens.muted_foreground,
                        false,
                        true,
                    );
                });
            });
            if project.pinned {
                status_badge(ui, "neutral", "Pinned", cx);
            }
        });

        // repo selector / mono root line
        if project.repos.len() > 1 {
            let value = model
                .repo_root
                .clone()
                .or_else(|| project.repos.first().cloned())
                .unwrap_or_default();
            labeled_select(ui, "Repo", &select_node("Project repo", &value), cx);
        } else if project.repos.len() == 1 {
            // Tooltip trigger content only (popup closed): `truncate
            // font-mono text-xs text-muted-foreground`.
            ui.row().w_fill().h(16.0).items_center().children(|ui| {
                styled_text(
                    ui,
                    &project.repos[0],
                    12.0,
                    cx.tokens.muted_foreground,
                    false,
                    true,
                );
            });
        }

        // shell select only when `scripts run` is supported
        if model.cap.supports_mutation("scripts run") == Some(true) {
            labeled_select(ui, "Shell", &select_node("Script shell", &model.shell), cx);
        }

        // scripts list body — Web order: no-repos → loading → error →
        // empty → list (result null renders an empty SurfaceGroup).
        if project.repos.is_empty() {
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some("This project has no repos"), None, cx);
            });
        } else if model.scripts.loading && model.scripts.result.is_none() {
            skeleton_rows(ui, cx);
        } else if let Some(err) = &model.scripts.error {
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some("Scripts unavailable"), Some(err), cx);
            });
        } else {
            match &model.scripts.result {
                Some(scripts) if scripts.is_empty() => {
                    group(ui, cx, |ui, cx| {
                        surface_row(
                            ui,
                            Some("No scripts resolved"),
                            Some("The plugin resolved no scripts for this project/repo."),
                            cx,
                        );
                    });
                }
                Some(scripts) => {
                    let can_run = model.cap.supports_mutation("scripts run") == Some(true);
                    group_rows(ui, true, scripts.len(), cx, |ui, cx, i| {
                        let s = &scripts[i];
                        let busy = model.busy_name.as_deref() == Some(s.name.as_str());
                        script_row(ui, s, project, busy, can_run, cx);
                    });
                }
                None => {
                    group(ui, cx, |_, _| {});
                }
            }
        }

        // `canRun === false` footer — unsupported mutation row.
        if model.cap.supports_mutation("scripts run") == Some(false) {
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some(UNSUPPORTED_TEXT), Some("(scripts run)"), cx);
            });
        }
    });
}

// ------------------------------------------------------------------
// runs section
// ------------------------------------------------------------------

fn run_row(ui: &mut Ui<'_>, run: &ScriptRun, selected: bool, cx: &mut MountCx) {
    // `<button class="flex w-full items-center gap-2 px-3 py-2.5
    // sm:px-4 [selected:bg-accent]">` — label = textContent concat.
    let mut label = run.result.clone();
    label.push_str(&run_display_name(run));
    label.push_str(&format!(
        "{} · {}",
        run.repo_root
            .as_deref()
            .or(run.cwd.as_deref())
            .unwrap_or(&run.run_id),
        format_time(run.started_at.as_deref())
    ));
    if let Some(code) = run.exit_code {
        label.push_str(&format!("exit {code}"));
    }
    let accent = cx.tokens.accent;
    surface(ui, Role::Button, &label, true, false, |ui| {
        let mut row = ui.row().w_fill().items_center().gap(8.0).px(16.0).py(10.0);
        if selected {
            row = row.bg(accent);
        }
        row.children(|ui| {
            status_badge(ui, result_status(&run.result), &run.result, cx);
            ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                ui.row().w_fill().h(20.0).items_center().children(|ui| {
                    fg_text(ui, &run_display_name(run), 14.0, false, cx);
                });
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &format!(
                            "{} · {}",
                            run.repo_root
                                .as_deref()
                                .or(run.cwd.as_deref())
                                .unwrap_or(&run.run_id),
                            format_time(run.started_at.as_deref())
                        ),
                        12.0,
                        cx.tokens.muted_foreground,
                        false,
                        true,
                    );
                });
            });
            if let Some(code) = run.exit_code {
                ui.row().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &format!("exit {code}"),
                        12.0,
                        cx.tokens.muted_foreground,
                        false,
                        false,
                    );
                });
            }
        });
    });
}

/// `<pre>` log/command block — `rounded-md border border-border
/// bg-muted/40 p-2 font-mono text-xs whitespace-pre-wrap break-all`.
fn pre_block(ui: &mut Ui<'_>, content: &str, max_h: f32, cx: &MountCx) {
    let t = cx.tokens;
    ui.column()
        .w_fill()
        .max_h(max_h)
        .rounded(6.0)
        .border(1.0, t.border)
        .bg(t.muted.alpha(0.4))
        .p(8.0)
        .children(|ui| {
            drop(
                ui.text(content.to_string())
                    .text_size(12.0)
                    .text_color(t.foreground)
                    .mono(),
            );
        });
}

/// `dl` row — `dt.w-16.shrink-0.text-muted-foreground` + `dd` variants.
fn detail_row(
    ui: &mut Ui<'_>,
    term: &str,
    value: &str,
    mono: bool,
    destructive: bool,
    cx: &MountCx,
) {
    ui.row().w_fill().gap(8.0).children(|ui| {
        ui.row().w(64.0).h(16.0).items_center().children(|ui| {
            muted_text(ui, term, cx);
        });
        let color = if destructive {
            cx.tokens.destructive
        } else {
            cx.tokens.foreground
        };
        ui.row()
            .min_w(0.0)
            .w(Sizing::FILL)
            .h(16.0)
            .items_center()
            .children(|ui| {
                styled_text(ui, value, 12.0, color, false, mono);
            });
    });
}

fn run_detail(ui: &mut Ui<'_>, run: &ScriptRun, can_stop: bool, model: &Model, cx: &mut MountCx) {
    // `SurfaceGroup divided={false} className="flex flex-col gap-3 p-3"`
    // — group chrome + 12px padding/gap column.
    let border = cx.tokens.border.alpha(0.6);
    let card = cx.tokens.card.alpha(0.4);
    ui.column()
        .w_fill()
        .rounded(12.0)
        .border(1.0, border)
        .bg(card)
        .p(12.0)
        .gap(12.0)
        .children(|ui| {
            // header row `flex flex-wrap items-center gap-2`
            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                ui.row().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &run.run_id,
                        12.0,
                        cx.tokens.foreground,
                        false,
                        true,
                    );
                });
                status_badge(ui, result_status(&run.result), &run.result, cx);
                if let Some(code) = run.exit_code {
                    ui.row().h(16.0).items_center().children(|ui| {
                        styled_text(
                            ui,
                            &format!("exit {code}"),
                            12.0,
                            cx.tokens.muted_foreground,
                            false,
                            false,
                        );
                    });
                }
                if is_active_result(&run.result) && can_stop {
                    button::render(
                        ui,
                        &json!({ "size": "xs", "variant": "secondary", "disabled": model.stop_busy }),
                        &[Node::Text {
                            text: "Stop".to_string(),
                        }],
                        cx,
                    );
                }
            });

            // stopping / stop_unconfirmed note
            if run.result == "stopping" || run.result == "stop_unconfirmed" {
                let note = if run.result == "stopping" {
                    "Stop requested — awaiting exit confirmation".to_string()
                } else {
                    "Stop requested but exit could not be confirmed — still reconciling".to_string()
                };
                let note = if run.stop_requested_at.is_some() {
                    format!(
                        "{} (since {})",
                        note,
                        format_time(run.stop_requested_at.as_deref())
                    )
                } else {
                    note
                };
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    muted_text(ui, &note, cx);
                });
            }

            // `dl flex flex-col gap-1 text-xs`
            ui.column().w_fill().gap(4.0).children(|ui| {
                detail_row(
                    ui,
                    "Script",
                    &run.script_name
                        .clone()
                        .or_else(|| run.script_id.clone())
                        .unwrap_or_else(|| "—".to_string()),
                    false,
                    false,
                    cx,
                );
                detail_row(
                    ui,
                    "Repo",
                    &run.repo_root.clone().or_else(|| run.cwd.clone()).unwrap_or_else(|| "—".to_string()),
                    true,
                    false,
                    cx,
                );
                detail_row(ui, "Started", &format_time(run.started_at.as_deref()), false, false, cx);
                detail_row(ui, "Finished", &format_time(run.finished_at.as_deref()), false, false, cx);
                if run.stop_requested_at.is_some() {
                    detail_row(
                        ui,
                        "Stop req.",
                        &format_time(run.stop_requested_at.as_deref()),
                        false,
                        false,
                        cx,
                    );
                }
                if let Some(family) = &run.shell_family {
                    let shell_text = match &run.shell_source {
                        Some(src) => format!("{family} · {}", shell_source_label(src)),
                        None => family.clone(),
                    };
                    detail_row(ui, "Shell", &shell_text, false, false, cx);
                }
                if run.host.is_some() || run.session_key.is_some() {
                    let host_text = match &run.session_key {
                        Some(key) => format!("{} · {key}", run.host.as_deref().unwrap_or("—")),
                        None => run.host.clone().unwrap_or_else(|| "—".to_string()),
                    };
                    detail_row(ui, "Host", &host_text, true, false, cx);
                }
                if let Some(err) = &run.error {
                    detail_row(ui, "Error", err, false, true, cx);
                }
            });

            // command_line pre (max-h-24 = 96px)
            if let Some(cmd) = &run.command_line {
                pre_block(ui, cmd, 96.0, cx);
            }

            // "Log" label + log states
            ui.row().w_fill().h(16.0).items_center().children(|ui| {
                let t = ui
                    .text("Log".to_string())
                    .text_size(12.0)
                    .text_color(cx.tokens.muted_foreground)
                    .font_medium();
                drop(t);
            });
            if model.run_logs.loading {
                // `<p role="status">` — muted 12px status line.
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    surface(ui, Role::Status, "Loading log…", true, false, |ui| {
                        muted_text(ui, "Loading log…", cx);
                    });
                });
            } else if let Some(err) = &model.run_logs.error {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    styled_text(
                        ui,
                        &format!("Log unavailable: {err}"),
                        12.0,
                        cx.tokens.destructive,
                        false,
                        false,
                    );
                });
            } else if let Some(log) = &model.run_logs.log {
                if !log.is_empty() {
                    pre_block(ui, log, 192.0, cx);
                } else {
                    ui.row().w_fill().h(16.0).items_center().children(|ui| {
                        muted_text(ui, "No log captured for this run", cx);
                    });
                }
            } else {
                ui.row().w_fill().h(16.0).items_center().children(|ui| {
                    muted_text(ui, "No log captured for this run", cx);
                });
            }
        });
}

fn runs_section(ui: &mut Ui<'_>, model: &Model, selected_id: Option<&str>, cx: &mut MountCx) {
    let supported = model.cap.supports("scripts");
    // Early capability/loading/error returns render `SurfaceSection
    // title="Runs"` WITHOUT the action slot.
    if matches!(model.cap, Cap::Unavailable) || supported == Some(false) {
        section(ui, cx, |ui, cx| {
            section_header(ui, "Runs", cx, |_, _| {});
            capability_message(ui, &model.cap, supported, Some("scripts"), cx);
        });
        return;
    }
    if model.runs.loading && model.runs.runs.is_none() {
        section(ui, cx, |ui, cx| {
            section_header(ui, "Runs", cx, |_, _| {});
            skeleton_rows(ui, cx);
        });
        return;
    }
    if let Some(err) = &model.runs.error {
        section(ui, cx, |ui, cx| {
            section_header(ui, "Runs", cx, |_, _| {});
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some("Runs unavailable"), Some(err), cx);
            });
        });
        return;
    }

    section(ui, cx, |ui, cx| {
        section_header(ui, "Runs", cx, |ui, cx| {
            refresh_button(ui, "Refresh runs", model.runs.loading, cx);
        });
        match &model.runs.runs {
            Some(runs) if runs.is_empty() => {
                group(ui, cx, |ui, cx| {
                    surface_row(ui, Some("No script runs recorded"), None, cx);
                });
            }
            Some(runs) => {
                group_rows(ui, true, runs.len(), cx, |ui, cx, i| {
                    run_row(
                        ui,
                        &runs[i],
                        selected_id == Some(runs[i].run_id.as_str()),
                        cx,
                    );
                });
            }
            None => {
                group(ui, cx, |_, _| {});
            }
        }
        // `canStop === false` footer.
        if model.cap.supports_mutation("scripts stop") == Some(false) {
            group(ui, cx, |ui, cx| {
                surface_row(ui, Some(UNSUPPORTED_TEXT), Some("(scripts stop)"), cx);
            });
        }
        if let Some(run) = &model.selected_run {
            let can_stop = model.cap.supports_mutation("scripts stop") == Some(true);
            run_detail(ui, run, can_stop, model, cx);
        }
    });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let model = parse_model(props);
    let selected_id = model.selected_project.as_ref().map(|p| p.id.as_str());
    let selected_run_id = model.selected_run.as_ref().map(|r| r.run_id.as_str());

    // `DialogPanel scrollAreaClassName="min-h-0 flex-1"` — ScrollArea +
    // `space-y-4 p-6` → padded column, 24px padding / 16px gaps.
    ui.column().w_fill().gap(16.0).p(24.0).children(|ui| {
        // header description — `text-sm text-muted-foreground`
        ui.row().w_fill().h(20.0).items_center().children(|ui| {
            text(
                ui,
                "Project-defined scripts from the rebuildup.projects plugin. Runs execute in dedicated herdr workspaces; results and logs are reported as the plugin records them.",
                14.0,
                cx.tokens.muted_foreground,
            );
        });

        match &model.cap {
            Cap::Unavailable | Cap::Probing => {
                capability_message(ui, &model.cap, None, Some("list"), cx);
            }
            Cap::Ready { .. } => {
                // `grid gap-4 sm:grid-cols-2` — two FILL columns,
                // gap-4 = 16px; right column `border-l sm:pl-4`.
                ui.row().w_fill().gap(16.0).items_start().children(|ui| {
                    ui.column().w(Sizing::FILL).min_w(0.0).children(|ui| {
                        projects_column(ui, &model, selected_id, cx);
                    });
                    // right column: 1px border-l hairline + pl-4
                    ui.row().w(Sizing::FILL).min_w(0.0).items_stretch().children(|ui| {
                        ui.column().w(1.0).bg(cx.tokens.border);
                        ui.column().w(Sizing::FILL).min_w(0.0).pl(16.0).children(|ui| {
                            scripts_pane(ui, &model, cx);
                        });
                    });
                });
                runs_section(ui, &model, selected_run_id, cx);
            }
        }
    });
}

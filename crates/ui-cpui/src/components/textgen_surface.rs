//! CPUI port of `src/components/TextGenSurface.tsx` (issue #939) —
//! `surfaces.textgen` slice, mounted through `TextGenSurfaceFixture`.
//!
//! The surface reads `useTextgenState(machine)` — a module store fed
//! by `refreshTextgen` (pluginList → capability). The fixture seeds
//! the store via `seedTextgenStateForStory`; this port reads the same
//! fixture props directly (the CPUI leg has no bridge/plugin store
//! yet, #940). Form state (`taskKind`, field values, provider, model,
//! pane ids, confirm dialog, generate report, git-context report) is
//! component-local and starts empty/static: the effective task is
//! `tasks[0]`, required-input notes and the disabled Generate button
//! render, and no result pane mounts. `SelectContent` popups are
//! unmounted on the Web leg when closed, so only triggers + hidden
//! input surrogates are emitted. Form inputs mount the real
//! `ui.text_input`/`ui.textarea` widgets (`input::render`/
//! `render_textarea`) with per-field editing state — the Web leg's
//! controlled inputs; callbacks/dispatch stay #940 scope.
//! `font-mono` paths/endpoints flatten
//! into surrounding runs; `toLocaleString` on `generatedAt` is
//! locale-bound (raw ISO rendered, recorded diff).

use std::collections::HashSet;

use cpui::accesskit::Role;
use cpui::{IconName, Place, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::badge;
use super::button;
use super::input;
use super::overlay::{hidden, surface, text};
use super::select;
use super::switch;

// ------------------------------------------------------------------
// prop helpers / fixture model (parsed TextgenCapability shape)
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

fn jnum(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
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

fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

struct Task {
    kind: String,
    description: Option<String>,
    paths: Vec<String>,
    input_fields: Vec<String>,
    required_input: Vec<String>,
    output: Option<String>,
    max_output_chars: Option<f64>,
    requires_opt_in: bool,
    opt_in: Option<String>,
}

struct AgentProvider {
    id: String,
    kind: Option<String>,
    enabled: bool,
    availability: Option<String>,
    warning: Option<String>,
    model: Option<String>,
    cost_note: Option<String>,
}

struct ApiProvider {
    id: String,
    kind: Option<String>,
    endpoint: Option<String>,
    model: Option<String>,
    enabled: bool,
    credential_configured: bool,
    cost_note: Option<String>,
}

struct CliProvider {
    status: Option<String>,
    reason: Option<String>,
}

struct Guards {
    expensive_task_opt_in: bool,
    quota_enabled: bool,
    quota_max_used_percent: Option<f64>,
    quota_provider: Option<String>,
}

struct GitIntegration {
    status: Option<String>,
    plugin_id: Option<String>,
    plugin_root: Option<String>,
    resolved_via: Option<String>,
    git_tasks: Vec<String>,
    error: Option<String>,
}

struct Cap {
    contract: String,
    version: String,
    plugin: Option<String>,
    tasks: Vec<Task>,
    guards: Option<Guards>,
    agent_providers: Vec<AgentProvider>,
    api_providers: Vec<ApiProvider>,
    cli_provider: Option<CliProvider>,
    agent_manifests: Option<String>,
    git_integration: Option<GitIntegration>,
    commands: HashSet<String>,
    mutation_commands: HashSet<String>,
    config_warnings: Vec<String>,
    generated_at: Option<String>,
}

impl Cap {
    /// `textgenSupports` — `commands.has(command)`.
    fn supports(&self, command: &str) -> bool {
        self.commands.contains(command)
    }
    /// `textgenSupportsMutation("generate")` — allowlist ∩
    /// mutation_commands ∩ commands.
    fn supports_generate_mutation(&self) -> bool {
        self.mutation_commands.contains("generate") && self.commands.contains("generate")
    }
}

fn parse_task(v: &Value) -> Task {
    Task {
        kind: jstr(v, "kind").unwrap_or("").to_string(),
        description: opt_str(jget(v, "description")),
        paths: str_list(jget(v, "paths")),
        input_fields: str_list(jget(v, "inputFields")),
        required_input: str_list(jget(v, "requiredInput")),
        output: opt_str(jget(v, "output")),
        max_output_chars: jnum(v, "maxOutputChars"),
        requires_opt_in: jbool(v, "requiresOptIn"),
        opt_in: opt_str(jget(v, "optIn")),
    }
}

fn parse_agent_provider(v: &Value) -> AgentProvider {
    AgentProvider {
        id: jstr(v, "id").unwrap_or("").to_string(),
        kind: opt_str(jget(v, "kind")),
        // `enabled !== false` in the doc parser.
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        availability: opt_str(jget(v, "availability")),
        warning: opt_str(jget(v, "warning")),
        model: opt_str(jget(v, "model")),
        cost_note: opt_str(jget(v, "costNote")),
    }
}

fn parse_api_provider(v: &Value) -> ApiProvider {
    ApiProvider {
        id: jstr(v, "id").unwrap_or("").to_string(),
        kind: opt_str(jget(v, "kind")),
        endpoint: opt_str(jget(v, "endpoint")),
        model: opt_str(jget(v, "model")),
        // `enabled === true` in the doc parser.
        enabled: jbool(v, "enabled"),
        credential_configured: jbool(v, "credentialConfigured"),
        cost_note: opt_str(jget(v, "costNote")),
    }
}

fn parse_capability(props: &Value) -> Option<Cap> {
    let raw = jget(props, "capability")?;
    if raw.is_null() {
        return None;
    }
    let guards = jget(raw, "guards")
        .filter(|g| g.is_object())
        .map(|g| Guards {
            expensive_task_opt_in: jbool(g, "expensiveTaskOptIn"),
            quota_enabled: jbool(g, "quotaEnabled"),
            quota_max_used_percent: jnum(g, "quotaMaxUsedPercent"),
            quota_provider: opt_str(jget(g, "quotaProvider")),
        });
    let cli_provider = jget(raw, "cliProvider")
        .filter(|c| c.is_object())
        .map(|c| CliProvider {
            status: opt_str(jget(c, "status")),
            reason: opt_str(jget(c, "reason")),
        });
    let git_integration = jget(raw, "gitIntegration")
        .filter(|g| g.is_object())
        .map(|g| GitIntegration {
            status: opt_str(jget(g, "status")),
            plugin_id: opt_str(jget(g, "pluginId")),
            plugin_root: opt_str(jget(g, "pluginRoot")),
            resolved_via: opt_str(jget(g, "resolvedVia")),
            git_tasks: str_list(jget(g, "gitTasks")),
            error: opt_str(jget(g, "error")),
        });
    Some(Cap {
        contract: jstr(raw, "contract")
            .unwrap_or("herdr-plugins.textgen/v1")
            .to_string(),
        version: jstr(raw, "version").unwrap_or("0.9.0").to_string(),
        plugin: opt_str(jget(raw, "plugin")),
        tasks: jarr(raw, "tasks").iter().map(parse_task).collect(),
        guards,
        agent_providers: jarr(raw, "agentProviders")
            .iter()
            .map(parse_agent_provider)
            .collect(),
        api_providers: jarr(raw, "apiProviders")
            .iter()
            .map(parse_api_provider)
            .collect(),
        cli_provider,
        agent_manifests: opt_str(jget(raw, "agentManifests")),
        git_integration,
        commands: str_list(jget(raw, "commands")).into_iter().collect(),
        mutation_commands: str_list(jget(raw, "mutationCommands"))
            .into_iter()
            .collect(),
        config_warnings: str_list(jget(raw, "configWarnings")),
        generated_at: opt_str(jget(raw, "generatedAt")),
    })
}

// ------------------------------------------------------------------
// painters (same conventions as secrets/projects surfaces)
// ------------------------------------------------------------------

fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 12.0, cx.tokens.muted_foreground);
}

/// `text-2xs` — 11px.
fn t2xs(ui: &mut Ui<'_>, s: &str, color: cpui::Color) {
    text(ui, s, 11.0, color);
}

fn muted70(cx: &MountCx) -> cpui::Color {
    cx.tokens.muted_foreground.alpha(0.7)
}

fn fg_text(ui: &mut Ui<'_>, s: &str, size: f32, medium: bool, cx: &MountCx) {
    let t = ui
        .text(s.to_string())
        .text_size(size)
        .text_color(cx.tokens.foreground);
    drop(if medium { t.font_medium() } else { t });
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

/// Section `h3.text-2xs.font-medium.uppercase.tracking-wide
/// .text-muted-foreground` — painted uppercase, semantic label keeps
/// textContent. `fill_w` mirrors block-vs-flex-item width.
fn section_heading(ui: &mut Ui<'_>, title: &str, fill_w: bool, cx: &MountCx) {
    surface(ui, Role::Heading, title, fill_w, false, |ui| {
        ui.row().w_fill().h(16.0).items_center().children(|ui| {
            // Web `font-medium`; `tracking-wide` has no CPUI
            // letter-spacing equivalent (recorded diff).
            drop(
                ui.text(title.to_uppercase())
                    .text_size(11.0)
                    .font_medium()
                    .text_color(cx.tokens.muted_foreground),
            );
        });
    });
}

/// `text-2xs` muted line inside the 16px line box.
fn t2xs_line(ui: &mut Ui<'_>, s: &str, color: cpui::Color, cx: &MountCx) {
    ui.row().w_fill().h(16.0).items_center().children(|ui| {
        t2xs(ui, s, color);
    });
    let _ = cx;
}

/// Info/warning card — `rounded-md border border-border/60 px-2
/// py-1.5` with `gap-0.5` children.
fn info_card(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
    let border = cx.tokens.border.alpha(0.6);
    ui.column()
        .w_fill()
        .gap(2.0)
        .rounded(6.0)
        .border(1.0, border)
        .px(8.0)
        .py(6.0)
        .children(|ui| build(ui, cx));
}

fn icon_node() -> Node {
    Node::Component {
        component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
        props: Some(json!({ "size": "sm", "refreshing": false })),
        children: vec![],
    }
}

/// `<Button size="xs" variant="ghost" aria-label="Refresh textgen">`
/// with RefreshIcon + "Refresh" text.
fn refresh_button(ui: &mut Ui<'_>, cx: &mut MountCx) {
    button::render(
        ui,
        &json!({ "size": "xs", "variant": "ghost", "aria-label": "Refresh textgen" }),
        &[
            icon_node(),
            Node::Text {
                text: "Refresh".to_string(),
            },
        ],
        cx,
    );
}

/// Lucide glyph on a square canvas — counts one `icon` asset.
fn glyph(ui: &mut Ui<'_>, name: IconName, size: f32, color: cpui::Color, cx: &mut MountCx) {
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    let (iw, ih, idx) = super::overlay::icon_canvas_metrics(cx, size);
    ui.canvas(iw, ih).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(
            name,
            Rect::new(1.0 + idx, 1.0, size - 2.0, size - 2.0),
            color,
        );
    });
}

/// Hand-rolled `Button size="xs" variant="ghost"` with a lucide glyph
/// + text — `button::render` cannot mix glyph and text children.
fn ghost_xs_button(ui: &mut Ui<'_>, cx: &mut MountCx, icon: IconName, label: &str, aria: &str) {
    let prev_icon = cx.in_button_icon;
    cx.in_button_icon = true;
    let spec = button::size_spec("xs");
    let look = button::variant_look("ghost", &cx.tokens, cx.dark);
    ui.stack().children(|ui| {
        let mut row = ui
            .row()
            .h(spec.h)
            .px(spec.px)
            .gap(4.0)
            .rounded(4.0)
            .items_center();
        if let Some(bg) = look.bg {
            row = row.bg(bg);
        }
        row.children(|ui| {
            glyph(ui, icon, 14.0, look.fg, cx);
            fg_text(ui, label, spec.font, false, cx);
        });
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .rounded(4.0)
            .aria_role(Role::Button)
            .aria_label(aria.to_string())
            .paint(|_| {});
    });

    cx.in_button_icon = prev_icon;
}

/// Closed `Select` — hidden input surrogate + trigger only (the Web
/// `SelectContent` stays unmounted when closed).
fn closed_select(ui: &mut Ui<'_>, value: &str, class_name: &str, cx: &mut MountCx) {
    ui.overlay(Place::Exact(0.0, 0.0)).children(|ui| {
        hidden(ui, Role::TextInput, "");
    });
    select::render_trigger(
        ui,
        &json!({ "className": class_name }),
        &[Node::Text {
            text: value.to_string(),
        }],
        cx,
    );
}

/// `<Input size="sm">` inside a fixed/flex width wrapper — the Web
/// `w-N`/`flex-1`/`min-w-N` classes. The wrapper owns the width; the
/// input stack fills it. `textarea` selects the `<Textarea rows={4}>`
/// path for `LONG_INPUT_FIELDS`.
fn sized_input(
    ui: &mut Ui<'_>,
    class_name: &str,
    mut props: Value,
    textarea: bool,
    cx: &mut MountCx,
) {
    let mut w_fill = false;
    let mut fixed: Option<f32> = None;
    let mut min_w: Option<f32> = None;
    for tok in class_name.split_whitespace() {
        if tok == "flex-1" {
            w_fill = true;
        } else if let Some(rest) = tok.strip_prefix("min-w-") {
            if let Ok(n) = rest.parse::<f32>() {
                min_w = Some(n * 4.0);
            }
        } else if let Some(rest) = tok.strip_prefix("w-") {
            if let Ok(n) = rest.parse::<f32>() {
                fixed = Some(n * 4.0);
            }
        }
    }
    let mut col = ui.column().min_w(0.0);
    col = if w_fill {
        col.w_fill()
    } else {
        match fixed {
            Some(px) => col.w(px),
            None => col.w_fill(),
        }
    };
    if let Some(mw) = min_w {
        col = col.min_w(mw);
    }
    if textarea {
        props["rows"] = json!(4);
    }
    col.children(|ui| {
        if textarea {
            input::render_textarea(ui, &props, &[], cx);
        } else {
            input::render(ui, &props, &[], cx);
        }
    });
}

/// `<Label>` — `text-2xs font-medium text-muted-foreground`, `w-28
/// shrink-0` for single-line fields.
fn field_label(ui: &mut Ui<'_>, label: &str, fixed_w: bool, cx: &MountCx) {
    let mut col = ui.column().min_w(0.0);
    col = if fixed_w { col.w(112.0) } else { col.w_fill() };
    col.children(|ui| {
        ui.row().h(16.0).items_center().children(|ui| {
            let t = ui
                .text(label.to_string())
                .text_size(11.0)
                .text_color(cx.tokens.muted_foreground);
            drop(t.font_medium());
        });
    });
}

// ------------------------------------------------------------------
// sections
// ------------------------------------------------------------------

/// `availabilityStatus` — manifest→ok, not_in_manifests→warning,
/// unverified→info, else neutral.
fn availability_status(availability: Option<&str>) -> &'static str {
    match availability {
        Some("manifest") => "ok",
        Some("not_in_manifests") => "warning",
        Some("unverified") => "info",
        _ => "neutral",
    }
}

fn task_row(ui: &mut Ui<'_>, task: &Task, cx: &mut MountCx) {
    info_card(ui, cx, |ui, cx| {
        // Row 1: kind (text-2xs muted) + description (text-xs medium,
        // flex-1) + opt-in badge.
        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
            ui.row().h(16.0).items_center().children(|ui| {
                t2xs(ui, &task.kind, cx.tokens.muted_foreground);
            });
            ui.row()
                .min_w(0.0)
                .w(Sizing::FILL)
                .h(16.0)
                .items_center()
                .children(|ui| {
                    fg_text(
                        ui,
                        task.description.as_deref().unwrap_or(&task.kind),
                        12.0,
                        true,
                        cx,
                    );
                });
            if task.requires_opt_in {
                status_badge(ui, "warning", "opt-in", cx);
            }
        });
        // Row 2: paths + output + required — text-2xs muted, gap-x-3.
        ui.row().w_fill().items_center().gap(12.0).children(|ui| {
            for path in &task.paths {
                ui.row().h(16.0).items_center().children(|ui| {
                    t2xs(ui, path, cx.tokens.muted_foreground);
                });
            }
            if let Some(output) = &task.output {
                let max = task
                    .max_output_chars
                    .map(|n| format!(" (≤{n} chars)"))
                    .unwrap_or_default();
                ui.row().h(16.0).items_center().children(|ui| {
                    t2xs(
                        ui,
                        &format!("output: {output}{max}"),
                        cx.tokens.muted_foreground,
                    );
                });
            }
            if task.required_input.is_empty() {
                ui.row().h(16.0).items_center().children(|ui| {
                    t2xs(
                        ui,
                        "no required input",
                        cx.tokens.muted_foreground.alpha(0.7),
                    );
                });
            } else {
                ui.row().min_w(0.0).h(16.0).items_center().children(|ui| {
                    t2xs(
                        ui,
                        &format!("requires: {}", task.required_input.join(", ")),
                        cx.tokens.muted_foreground,
                    );
                });
            }
        });
        if !task.input_fields.is_empty() {
            t2xs_line(
                ui,
                &format!("input fields: {}", task.input_fields.join(", ")),
                muted70(cx),
                cx,
            );
        }
    });
}

fn tasks_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Task registry", true, cx);
        if cap.tasks.is_empty() {
            t2xs_line(
                ui,
                "no tasks advertised by this plugin build",
                cx.tokens.muted_foreground,
                cx,
            );
        } else {
            ui.column().w_fill().gap(4.0).children(|ui| {
                for task in &cap.tasks {
                    task_row(ui, task, cx);
                }
            });
        }
    });
}

fn provider_card_header(
    ui: &mut Ui<'_>,
    kind_label: &str,
    id: &str,
    badges: &[(&str, &str)],
    cx: &mut MountCx,
) {
    ui.row().w_fill().items_center().gap(8.0).children(|ui| {
        ui.row().h(16.0).items_center().children(|ui| {
            t2xs(ui, kind_label, cx.tokens.muted_foreground);
        });
        ui.row()
            .min_w(0.0)
            .w(Sizing::FILL)
            .h(16.0)
            .items_center()
            .children(|ui| {
                t2xs(ui, id, cx.tokens.foreground);
            });
        for (status, label) in badges {
            status_badge(ui, status, label, cx);
        }
    });
}

fn provider_meta_row(ui: &mut Ui<'_>, parts: &[String], cx: &mut MountCx) {
    ui.row().w_fill().items_center().gap(12.0).children(|ui| {
        for part in parts {
            ui.row().min_w(0.0).h(16.0).items_center().children(|ui| {
                t2xs(ui, part, cx.tokens.muted_foreground);
            });
        }
    });
}

fn providers_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Providers", true, cx);
        ui.column().w_fill().gap(4.0).children(|ui| {
            for p in &cap.agent_providers {
                info_card(ui, cx, |ui, cx| {
                    let mut badges = vec![];
                    if !p.enabled {
                        badges.push(("neutral", "disabled"));
                    }
                    badges.push((
                        availability_status(p.availability.as_deref()),
                        p.availability.as_deref().unwrap_or("unknown"),
                    ));
                    provider_card_header(ui, "agent", &p.id, &badges, cx);
                    let mut parts = vec![];
                    if let Some(k) = &p.kind {
                        parts.push(format!("kind {k}"));
                    }
                    if let Some(m) = &p.model {
                        parts.push(format!("model {m}"));
                    }
                    if let Some(c) = &p.cost_note {
                        parts.push(c.clone());
                    }
                    if !parts.is_empty() {
                        provider_meta_row(ui, &parts, cx);
                    }
                    if let Some(w) = &p.warning {
                        t2xs_line(ui, &format!("warning: {w}"), cx.tokens.warning, cx);
                    }
                });
            }
            for p in &cap.api_providers {
                info_card(ui, cx, |ui, cx| {
                    let mut badges = vec![];
                    if !p.enabled {
                        badges.push(("neutral", "disabled"));
                    }
                    badges.push((
                        if p.credential_configured {
                            "ok"
                        } else {
                            "warning"
                        },
                        if p.credential_configured {
                            "credential ok"
                        } else {
                            "no credential"
                        },
                    ));
                    provider_card_header(ui, "api", &p.id, &badges, cx);
                    let mut parts = vec![];
                    if let Some(k) = &p.kind {
                        parts.push(format!("kind {k}"));
                    }
                    if let Some(e) = &p.endpoint {
                        parts.push(e.clone());
                    }
                    if let Some(m) = &p.model {
                        parts.push(format!("model {m}"));
                    }
                    if let Some(c) = &p.cost_note {
                        parts.push(c.clone());
                    }
                    if !parts.is_empty() {
                        provider_meta_row(ui, &parts, cx);
                    }
                });
            }
            if let Some(cli) = &cap.cli_provider {
                let reason = cli
                    .reason
                    .as_ref()
                    .map(|r| format!(" — {r}"))
                    .unwrap_or_default();
                t2xs_line(
                    ui,
                    &format!(
                        "cli path: {}{reason}",
                        cli.status.as_deref().unwrap_or("unsupported")
                    ),
                    cx.tokens.muted_foreground,
                    cx,
                );
            }
            if cap.agent_providers.is_empty()
                && cap.api_providers.is_empty()
                && cap.cli_provider.is_none()
            {
                t2xs_line(
                    ui,
                    "no providers advertised",
                    cx.tokens.muted_foreground,
                    cx,
                );
            }
        });
    });
}

fn guards_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let Some(guards) = &cap.guards else {
        return;
    };
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Guards", true, cx);
        ui.row().w_fill().items_center().gap(6.0).children(|ui| {
            status_badge(
                ui,
                if guards.expensive_task_opt_in {
                    "warning"
                } else {
                    "neutral"
                },
                &format!(
                    "expensiveTaskOptIn {}",
                    if guards.expensive_task_opt_in {
                        "on"
                    } else {
                        "off"
                    }
                ),
                cx,
            );
            status_badge(
                ui,
                if guards.quota_enabled {
                    "info"
                } else {
                    "neutral"
                },
                &format!(
                    "quota check {}",
                    if guards.quota_enabled {
                        "enabled"
                    } else {
                        "disabled"
                    }
                ),
                cx,
            );
            if guards.quota_enabled {
                if let Some(pct) = guards.quota_max_used_percent {
                    ui.row().h(16.0).items_center().children(|ui| {
                        t2xs(ui, &format!("blocks at ≥{pct}% used"), muted70(cx));
                    });
                }
                if let Some(provider) = &guards.quota_provider {
                    ui.row().min_w(0.0).h(16.0).items_center().children(|ui| {
                        t2xs(ui, &format!("via {provider}"), muted70(cx));
                    });
                }
            }
            if let Some(manifests) = &cap.agent_manifests {
                ui.row().h(16.0).items_center().children(|ui| {
                    t2xs(ui, &format!("agent manifests: {manifests}"), muted70(cx));
                });
            }
        });
    });
}

fn git_integration_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let Some(git) = &cap.git_integration else {
        return;
    };
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Git / forge context", true, cx);
        info_card(ui, cx, |ui, cx| {
            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                status_badge(
                    ui,
                    if git.status.as_deref() == Some("resolved") {
                        "ok"
                    } else {
                        "warning"
                    },
                    git.status.as_deref().unwrap_or("unknown"),
                    cx,
                );
                ui.row()
                    .min_w(0.0)
                    .w(Sizing::FILL)
                    .h(16.0)
                    .items_center()
                    .children(|ui| {
                        t2xs(
                            ui,
                            git.plugin_id.as_deref().unwrap_or("rebuildup.git"),
                            cx.tokens.foreground,
                        );
                    });
            });
            if git.status.as_deref() == Some("resolved") {
                let mut parts = vec![];
                if let Some(root) = &git.plugin_root {
                    parts.push(root.clone());
                }
                if let Some(via) = &git.resolved_via {
                    parts.push(format!("via {via}"));
                }
                if !git.git_tasks.is_empty() {
                    parts.push(format!("tasks: {}", git.git_tasks.join(", ")));
                }
                provider_meta_row(ui, &parts, cx);
            } else {
                let err = git
                    .error
                    .as_ref()
                    .map(|e| format!(" — {e}"))
                    .unwrap_or_default();
                t2xs_line(
                    ui,
                    &format!("git context unavailable{err}; git tasks fall back to manual input"),
                    cx.tokens.muted_foreground,
                    cx,
                );
            }
        });
    });
}

/// `LONG_INPUT_FIELDS` — bulk-text fields render `<Textarea rows={4}>`
/// on Web; the CPUI leg mounts the widget's `multiline(4)` arm via
/// `input::render_textarea`.
const LONG_INPUT_FIELDS: &[&str] = &[
    "diff",
    "context",
    "commits",
    "issue_refs",
    "pr_context",
    "instructions",
    "conventions",
];

const GIT_PANE_TASKS: &[&str] = &["branch_name", "commit_message", "pr_content"];

fn git_context_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if !cap.supports("git-context") {
        return;
    }
    // gitTasks = capability.gitIntegration.gitTasks or the fallback
    // triple; effectiveTask = first entry.
    let git_tasks: Vec<String> = cap
        .git_integration
        .as_ref()
        .filter(|g| !g.git_tasks.is_empty())
        .map(|g| g.git_tasks.clone())
        .unwrap_or_else(|| {
            ["branch_name", "commit_message", "pr_content"]
                .iter()
                .map(|s| s.to_string())
                .collect()
        });
    let effective_task = git_tasks.first().cloned().unwrap_or_default();

    ui.column().w_fill().gap(6.0).children(|ui| {
        // Header row: h3 + Preview ghost-xs button (disabled — paneId
        // empty statically).
        ui.row().w_fill().items_center().justify_between().gap(8.0).children(|ui| {
            section_heading(ui, "Git context preview", false, cx);
            ghost_xs_button(ui, cx, IconName::Eye, "Preview", "Preview");
        });
        t2xs_line(
            ui,
            "read-only collection via rebuildup.git — the same fields `generate --git-pane` would feed, without invoking a provider",
            muted70(cx),
            cx,
        );
        // `<form>` — role=form; web accName resolves to the selected
        // git task value.
        surface(ui, Role::Form, &effective_task, true, false, |ui| {
            ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                closed_select(ui, &effective_task, "w-40", cx);
                sized_input(
                    ui,
                    "w-36",
                    json!({ "size": "sm", "placeholder": "pane id (e.g. w1:p1)", "aria-label": "Git pane" }),
                    false,
                    cx,
                );
                sized_input(
                    ui,
                    "min-w-40 flex-1",
                    json!({ "size": "sm", "placeholder": "git plugin root (optional)", "aria-label": "Git plugin root" }),
                    false,
                    cx,
                );
            });
        });
    });
}

fn config_warnings(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if cap.config_warnings.is_empty() {
        return;
    }
    ui.column().w_fill().gap(4.0).children(|ui| {
        section_heading(ui, "Config warnings", true, cx);
        for warning in &cap.config_warnings {
            t2xs_line(ui, warning, cx.tokens.warning, cx);
        }
    });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let status = jstr(props, "status").unwrap_or("ready");
    let unavailable_reason = jstr(props, "unavailableReason").unwrap_or("disabled");
    let unavailable_detail = opt_str(jget(props, "unavailableDetail"));
    let capability_error = opt_str(jget(props, "capabilityError"));
    let cap = parse_capability(props);

    // `UNAVAILABLE_LABELS`.
    let unavailable_label = match unavailable_reason {
        "not_installed" => "textgen plugin not installed",
        "disabled" => "textgen plugin disabled",
        "incompatible" => "textgen contract incompatible",
        "unreachable" => "textgen host unreachable",
        _ => "textgen unavailable",
    };

    // DialogPanel p-6 body.
    ui.column().w_fill().gap(16.0).p(24.0).children(|ui| {
        // Header row: description (text-2xs) + Refresh ghost-xs button.
        ui.row().w_fill().items_start().justify_between().gap(8.0).children(|ui| {
            ui.column().min_w(0.0).w_fill().children(|ui| {
                // Web `<p class="text-2xs">` wraps to two lines at the
                // panel width; with CTLine-parity advances and
                // exact-width wrapping the text does the same here.
                t2xs(
                    ui,
                    "Text generation from the rebuildup.textgen plugin — structured candidates (thread titles, branch names, commit messages, PR content, review guides, next prompts) produced through dedicated herdr agent panes or opt-in API generators. generate runs on demand with confirmation; results are shown once and never auto-applied or retained. watch-next-prompt/config writes stay gated off.",
                    cx.tokens.muted_foreground,
                );
            });
            refresh_button(ui, cx);
        });

        if status == "unavailable" {
            // `py-4 text-center text-xs` reason line.
            ui.row().w_fill().py(16.0).justify_center().children(|ui| {
                let detail = unavailable_detail
                    .as_ref()
                    .map(|d| format!(" — {d}"))
                    .unwrap_or_default();
                muted_text(ui, &format!("{unavailable_label}{detail}"), cx);
            });
        }

        if let Some(err) = &capability_error {
            t2xs_line(
                ui,
                &format!("capability failed: {err}"),
                cx.tokens.destructive,
                cx,
            );
        }

        if status == "ready" || cap.is_some() {
            match &cap {
                None => {
                    ui.row().w_fill().py(16.0).justify_center().children(|ui| {
                        muted_text(ui, "capability document unavailable on this host", cx);
                    });
                }
                Some(cap) => {
                    // `flex flex-col gap-4` section stack.
                    ui.column().w_fill().gap(16.0).children(|ui| {
                        generate_section_full(ui, cap, cx);
                        tasks_section(ui, cap, cx);
                        providers_section(ui, cap, cx);
                        guards_section(ui, cap, cx);
                        git_integration_section(ui, cap, cx);
                        git_context_section(ui, cap, cx);
                        config_warnings(ui, cap, cx);
                        // Contract footer — `text-2xs
                        // text-muted-foreground/70`.
                        let reported = cap
                            .generated_at
                            .as_ref()
                            .map(|g| format!(" · reported {g}"))
                            .unwrap_or_default();
                        t2xs_line(
                            ui,
                            &format!(
                                "contract {} · plugin {} v{}{}",
                                cap.contract,
                                cap.plugin.as_deref().unwrap_or("rebuildup.textgen"),
                                if cap.version.is_empty() {
                                    "?"
                                } else {
                                    cap.version.as_str()
                                },
                                reported
                            ),
                            muted70(cx),
                            cx,
                        );
                    });
                }
            }
        }
    });
}

/// Full `GenerateSection` — header, description, gated note or the
/// form card (task/provider selects, model input, input fields, git
/// pane inputs for git tasks, cwd/timeout row, required + opt-in
/// notes). Report/confirm/error are interaction-layer (never mounted
/// statically).
fn generate_section_full(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    if !cap.supports("generate") {
        return;
    }
    let allowed = cap.supports_generate_mutation();
    // Effective task = tasks[0] (taskKind state starts "").
    let task = cap.tasks.first();
    let effective_task_kind = task.map(|t| t.kind.as_str()).unwrap_or("");
    let is_git_task = GIT_PANE_TASKS.contains(&effective_task_kind);

    ui.column().w_fill().gap(6.0).children(|ui| {
        ui.row().w_fill().items_center().justify_between().gap(8.0).children(|ui| {
            section_heading(ui, "Generate", false, cx);
            status_badge(
                ui,
                if allowed { "warning" } else { "neutral" },
                if allowed { "mutation" } else { "gated off" },
                cx,
            );
        });
        // Description paragraph — muted/70 with a mono `generate` code
        // span and a foreground "not retained" span. The Web `<p>`
        // measures 17px: the inline `<code>`'s mono line box is taller
        // than the 16px text-2xs strut.
        ui.row().w_fill().h(17.0).items_center().children(|ui| {
            t2xs(ui, "runs the plugin's ", muted70(cx));
            let code = ui
                .text("generate".to_string())
                .text_size(11.0)
                .text_color(cx.tokens.foreground);
            drop(code.mono());
            t2xs(
                ui,
                " command — the agent path spawns a dedicated herdr pane and API generators spend per-token budget. The result is returned once and ",
                muted70(cx),
            );
            fg_text(ui, "not retained", 11.0, false, cx);
            t2xs(
                ui,
                " by the plugin; copy it before generating again.",
                muted70(cx),
            );
        });

        if !allowed {
            t2xs_line(
                ui,
                "generate is not in this host's mutation_commands (or not allowlisted client-side)",
                cx.tokens.muted_foreground,
                cx,
            );
        } else if cap.tasks.is_empty() {
            t2xs_line(ui, "no tasks advertised", cx.tokens.muted_foreground, cx);
        } else {
            // Form card — `flex flex-col gap-2 rounded-md border p-2`.
            ui.column()
                .w_fill()
                .gap(8.0)
                .rounded(6.0)
                .border(1.0, cx.tokens.border)
                .p(8.0)
                .children(|ui| {
                    // Row 1: Task select (w-44) + Provider select
                    // (min-w-40 flex-1) + model Input (w-36).
                    ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                        closed_select(ui, effective_task_kind, "w-44", cx);
                        closed_select(ui, "auto", "min-w-40 flex-1", cx);
                        sized_input(
                            ui,
                            "w-36",
                            json!({
                                "size": "sm",
                                "placeholder": "model (optional)",
                                "aria-label": "Model override"
                            }),
                            false,
                            cx,
                        );
                    });

                    // Input fields grid — `grid gap-1.5` (column).
                    if let Some(task) = task {
                        if !task.input_fields.is_empty() {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                for field in &task.input_fields {
                                    let required = task.required_input.contains(field);
                                    let label = format!(
                                        "{field}{}",
                                        if required { " *" } else { "" }
                                    );
                                    if field == "candidates" {
                                        // number input, w-24
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .gap(8.0)
                                            .children(|ui| {
                                                field_label(ui, &label, true, cx);
                                                sized_input(
                                                    ui,
                                                    "w-24",
                                                    json!({
                                                        "size": "sm",
                                                        "placeholder": "1–5",
                                                        "aria-label": label
                                                    }),
                                                    false,
                                                    cx,
                                                );
                                            });
                                    } else if LONG_INPUT_FIELDS.contains(&field.as_str()) {
                                        // `<Textarea rows={4}>` — the
                                        // widget's multiline arm.
                                        ui.column().w_fill().gap(2.0).children(|ui| {
                                            field_label(ui, &label, false, cx);
                                            sized_input(
                                                ui,
                                                "flex-1",
                                                json!({
                                                    "size": "sm",
                                                    "placeholder": field,
                                                    "aria-label": label
                                                }),
                                                true,
                                                cx,
                                            );
                                        });
                                    } else {
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .gap(8.0)
                                            .children(|ui| {
                                                field_label(ui, &label, true, cx);
                                                sized_input(
                                                    ui,
                                                    "min-w-0 flex-1",
                                                    json!({
                                                        "size": "sm",
                                                        "placeholder": field,
                                                        "aria-label": label
                                                    }),
                                                    false,
                                                    cx,
                                                );
                                            });
                                    }
                                }
                            });
                        }
                    }

                    // Git-pane inputs — only for git-pane tasks.
                    if is_git_task {
                        ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                            sized_input(
                                ui,
                                "min-w-48 flex-1",
                                json!({
                                    "size": "sm",
                                    "placeholder": "git pane id (optional — collects diff/commits via rebuildup.git)",
                                    "aria-label": "Git pane"
                                }),
                                false,
                                cx,
                            );
                            sized_input(
                                ui,
                                "min-w-36 flex-1",
                                json!({
                                    "size": "sm",
                                    "placeholder": "git plugin root (optional)",
                                    "aria-label": "Git plugin root"
                                }),
                                false,
                                cx,
                            );
                        });
                    }

                    // cwd + timeout + opt-in switch + Generate button
                    // (`ml-auto`).
                    ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                        sized_input(
                            ui,
                            "w-44",
                            json!({
                                "size": "sm",
                                "placeholder": "cwd (optional)",
                                "aria-label": "Working directory"
                            }),
                            false,
                            cx,
                        );
                        sized_input(
                            ui,
                            "w-32",
                            json!({
                                "size": "sm",
                                "placeholder": "timeout s (optional)",
                                "aria-label": "Timeout seconds"
                            }),
                            false,
                            cx,
                        );
                        if let Some(task) = task {
                            if task.requires_opt_in {
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    switch::render_switch(
                                        ui,
                                        &json!({
                                            "checked": false,
                                            "size": "sm",
                                            "aria-label": "Allow expensive task"
                                        }),
                                        &[],
                                        cx,
                                    );
                                    t2xs(
                                        ui,
                                        "allow expensive task",
                                        cx.tokens.muted_foreground,
                                    );
                                });
                            }
                        }
                        // Spacer pushes the button right (`ml-auto`).
                        ui.row().min_w(0.0).w(Sizing::FILL).children(|_| {});
                        // `<Button size="xs" disabled>` + SparklesIcon —
                        // canGenerate is false statically (required
                        // input empty), so the disabled chrome applies.
                        let spec = button::size_spec("xs");
                        let look = button::variant_look("default", &cx.tokens, cx.dark);
                        let prev_icon = cx.in_button_icon;
                        cx.in_button_icon = true;
                        ui.stack().children(|ui| {
                            let mut row = ui
                                .row()
                                .h(spec.h)
                                .px(spec.px)
                                .gap(4.0)
                                .rounded(4.0)
                                .items_center()
                                .opacity(0.64);
                            if let Some(bg) = look.bg {
                                row = row.bg(bg);
                            }
                            row.children(|ui| {
                                glyph(ui, IconName::Sparkle, 14.0, look.fg, cx);
                                fg_text(ui, "Generate", spec.font, false, cx);
                            });
                            ui.canvas(Sizing::FILL, Sizing::FILL)
                                .rounded(4.0)
                                .aria_role(Role::Button)
                                .aria_label("Generate".to_string())
                                .paint(|_| {});
                        });
                        cx.in_button_icon = prev_icon;
                    });

                    // Required-input note + opt-in note.
                    if let Some(task) = task {
                        if !is_git_task && !task.required_input.is_empty() {
                            t2xs_line(
                                ui,
                                &format!("required: {}", task.required_input.join(", ")),
                                muted70(cx),
                                cx,
                            );
                        }
                        if task.requires_opt_in {
                            if let Some(opt_in) = &task.opt_in {
                                t2xs_line(ui, opt_in, muted70(cx), cx);
                            }
                        }
                    }
                });
        }
    });
}

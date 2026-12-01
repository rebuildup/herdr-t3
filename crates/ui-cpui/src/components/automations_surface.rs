//! CPUI port of `src/components/AutomationsSurface.tsx` (issue #939) —
//! `automations.surface` slice, mounted through
//! `AutomationsSurfaceFixture`.
//!
//! The fixture props are a JSON-safe stand-in for the seeded
//! `AutomationsMachineState`: `AutomationsSurfaceFixture` (web) writes
//! the module store via `seedAutomationsStateForStory`, while this port
//! reads the same props directly — the CPUI leg has no bridge/plugin
//! store yet (#940). The capability probe (`cap`) resolves through
//! `plugin_call` and cannot be seeded, so fixture renders always show
//! the probe-in-flight chrome: no Reconcile header button and no
//! `TaskActions` row (recorded diff). `formatTime`'s `toLocaleString`
//! is locale-bound and renders the ISO timestamp verbatim here;
//! manifests keep `next_run_at: null` so both legs read "next —".
//! Task expansion/`TaskRuns` fetching, mutation dialogs and all
//! callbacks are interaction-layer (#940).

use cpui::accesskit::Role;
use cpui::{IconName, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::overlay::{prop_str, surface};
use super::{badge, surface as surface_layout};
use crate::mount::render_node;

// ------------------------------------------------------------------
// prop helpers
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

// ------------------------------------------------------------------
// fixture model (mirrors taskFromFixture defaults in the .tsx)
// ------------------------------------------------------------------

struct Task {
    name: String,
    enabled: bool,
    schedule: Value,
    destination: Value,
    run_count: f64,
    next_run_at: Option<String>,
    driver_state: String,
    driver_detail: Option<String>,
    missed_total: f64,
    missed_truncated: bool,
}

fn parse_task(v: &Value) -> Task {
    let driver = jget(v, "driver").cloned().unwrap_or(Value::Null);
    Task {
        name: jstr(v, "name")
            .map(str::to_string)
            .unwrap_or_else(|| jstr(v, "task_id").unwrap_or("").to_string()),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        // Defaults mirror EMPTY_SCHEDULE / EMPTY_DESTINATION in the
        // fixture (interval with null every_ms / pane with null id).
        schedule: jget(v, "schedule")
            .cloned()
            .unwrap_or_else(|| json!({ "type": "interval" })),
        destination: jget(v, "destination")
            .cloned()
            .unwrap_or_else(|| json!({ "kind": "pane" })),
        run_count: jnum(v, "run_count").unwrap_or(0.0),
        next_run_at: jstr(v, "next_run_at").map(str::to_string),
        driver_state: jstr(&driver, "state").unwrap_or("none").to_string(),
        driver_detail: jstr(&driver, "detail").map(str::to_string),
        missed_total: jnum(v, "missed_total").unwrap_or(0.0),
        missed_truncated: jbool(v, "missed_truncated"),
    }
}

// ------------------------------------------------------------------
// ported helpers (automations.ts / AutomationsSurface.tsx)
// ------------------------------------------------------------------

const WEEKDAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

fn format_every_ms(ms: f64) -> String {
    for (size, suffix) in [
        (86_400_000.0, "d"),
        (3_600_000.0, "h"),
        (60_000.0, "m"),
        (1_000.0, "s"),
    ] {
        if ms >= size && ms % size == 0.0 {
            return format!("{}{}", ms / size, suffix);
        }
    }
    format!("{ms}ms")
}

/// `automationsScheduleSummary` — unknown/reserved types render their
/// verbatim `type`.
fn schedule_summary(schedule: &Value) -> String {
    let ty = jstr(schedule, "type").unwrap_or("");
    match ty {
        "interval" => match jnum(schedule, "every_ms") {
            None => "interval (invalid)".to_string(),
            Some(ms) => format!("every {}", format_every_ms(ms)),
        },
        "fixed_time" => {
            let time = jstr(schedule, "time_of_day").unwrap_or("?");
            let days = match jget(schedule, "weekdays").and_then(Value::as_array) {
                None => "daily".to_string(),
                Some(days) => days
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|d| {
                        WEEKDAY_NAMES
                            .get(d as usize)
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| d.to_string())
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            };
            let zone = jstr(schedule, "time_zone")
                .map(|z| format!(" ({z})"))
                .unwrap_or_default();
            format!("{days} at {time}{zone}")
        }
        "once" => match jstr(schedule, "run_at") {
            None => "once (invalid)".to_string(),
            Some(at) => format!("once at {at}"),
        },
        "event" => {
            let on = jstr(schedule, "on").unwrap_or("unknown event");
            let filters = match jget(schedule, "filter").and_then(Value::as_object) {
                None => String::new(),
                Some(f) => {
                    let pairs: Vec<String> = f
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| format!("{k}={s}")))
                        .collect();
                    if pairs.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", pairs.join(" "))
                    }
                }
            };
            format!("on {on}{filters}")
        }
        "webhook" => "webhook (unsupported in v1)".to_string(),
        other => other.to_string(),
    }
}

/// `destinationSummary`.
fn destination_summary(destination: &Value) -> String {
    let kind = jstr(destination, "kind").unwrap_or("");
    match kind {
        "pane" => match jstr(destination, "pane_id") {
            Some(id) => format!("pane {id}"),
            None => "pane (unknown)".to_string(),
        },
        "launch" => {
            let agent = jstr(destination, "agent").unwrap_or("agent");
            let surface = jstr(destination, "surface").unwrap_or("surface");
            let parts: Vec<&str> = [agent, surface]
                .into_iter()
                .filter(|p| !p.is_empty())
                .collect();
            if parts.is_empty() {
                "launch".to_string()
            } else {
                parts.join(" → ")
            }
        }
        other => other.to_string(),
    }
}

fn driver_status(state: &str) -> &'static str {
    match state {
        "os-scheduler" | "watch" => "ok",
        "install_failed" => "error",
        "stale" => "warning",
        _ => "neutral",
    }
}

/// Concatenated textContent of the task disclosure button — same
/// order as the JSX children (name, schedule, destination, next,
/// runs, missed?, enabled, driver state).
fn task_label(task: &Task) -> String {
    let schedule = schedule_summary(&task.schedule);
    let destination = destination_summary(&task.destination);
    let runs = format!(
        "{} run{}",
        fmt_count(task.run_count),
        if task.run_count == 1.0 { "" } else { "s" }
    );
    let next = match &task.next_run_at {
        // `formatTime` is locale-bound; manifests keep null → "—".
        Some(iso) => format!("next {iso}"),
        None => "next —".to_string(),
    };
    let mut label = format!("{}{}{}{}{}", task.name, schedule, destination, next, runs);
    if task.missed_total > 0.0 {
        label.push_str(&format!(
            "{} missed{}",
            fmt_count(task.missed_total),
            if task.missed_truncated { "+" } else { "" }
        ));
    }
    label.push_str(if task.enabled { "enabled" } else { "disabled" });
    label.push_str(&task.driver_state);
    label
}

fn fmt_count(n: f64) -> String {
    if n.fract() == 0.0 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

// ------------------------------------------------------------------
// painters
// ------------------------------------------------------------------

fn muted_text_alpha(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    drop(
        ui.text(s.to_string())
            .text_size(11.0)
            .text_color(cx.tokens.muted_foreground.alpha(0.7)),
    );
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

fn glyph(ui: &mut Ui<'_>, name: IconName, size: f32, cx: &mut MountCx) {
    cx.assets_icon += 1;
    let color = cx.tokens.muted_foreground;
    ui.canvas(size, size).paint(move |p| {
        p.icon(name, Rect::new(0.0, 0.0, size, size), color);
    });
}

fn text_node(s: &str) -> Node {
    Node::Text {
        text: s.to_string(),
    }
}

// ------------------------------------------------------------------
// task row
// ------------------------------------------------------------------

fn task_row(ui: &mut Ui<'_>, task: &Task, cx: &mut MountCx) {
    let border = cx.tokens.border.alpha(0.6);
    let label = task_label(task);
    ui.column()
        .w_fill()
        .rounded(6.0)
        .border(1.0, border)
        .children(|ui| {
            // Disclosure `<button>` — one role=button surface whose
            // label is the concatenated textContent.
            surface(ui, Role::Button, &label, true, false, |ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .children(|ui| {
                        // ChevronDown `-rotate-90` when collapsed →
                        // points right; CalendarClock → Calendar
                        // approximation (cpui-icons has no CalendarClock).
                        glyph(ui, IconName::ChevronRight, 12.0, cx);
                        glyph(ui, IconName::Calendar, 14.0, cx);
                        ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                            // Line 1: name (text-sm medium) +
                            // schedule (text-2xs muted), baseline.
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .h(20.0)
                                .items_baseline()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.row()
                                        .min_w(0.0)
                                        .w(Sizing::FILL)
                                        .overflow_hidden()
                                        .items_center()
                                        .children(|ui| {
                                            drop(
                                                ui.text(task.name.clone())
                                                    .text_size(14.0)
                                                    .font_medium()
                                                    .text_color(cx.tokens.foreground),
                                            );
                                        });
                                    drop(
                                        ui.text(schedule_summary(&task.schedule))
                                            .text_size(11.0)
                                            .text_color(cx.tokens.muted_foreground),
                                    );
                                });
                            // Line 2: destination (truncate) +
                            // "next …" + "N runs" (text-2xs muted/70).
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .h(16.0)
                                .items_center()
                                .gap(8.0)
                                .children(|ui| {
                                    ui.row()
                                        .min_w(0.0)
                                        .w(Sizing::FILL)
                                        .overflow_hidden()
                                        .items_center()
                                        .children(|ui| {
                                            muted_text_alpha(
                                                ui,
                                                &destination_summary(&task.destination),
                                                cx,
                                            );
                                        });
                                    muted_text_alpha(
                                        ui,
                                        &match &task.next_run_at {
                                            Some(iso) => format!("next {iso}"),
                                            None => "next —".to_string(),
                                        },
                                        cx,
                                    );
                                    muted_text_alpha(
                                        ui,
                                        &format!(
                                            "{} run{}",
                                            fmt_count(task.run_count),
                                            if task.run_count == 1.0 { "" } else { "s" }
                                        ),
                                        cx,
                                    );
                                });
                        });
                        // Trailing badges.
                        if task.missed_total > 0.0 {
                            status_badge(
                                ui,
                                "warning",
                                &format!(
                                    "{} missed{}",
                                    fmt_count(task.missed_total),
                                    if task.missed_truncated { "+" } else { "" }
                                ),
                                cx,
                            );
                        }
                        status_badge(
                            ui,
                            if task.enabled { "ok" } else { "neutral" },
                            if task.enabled { "enabled" } else { "disabled" },
                            cx,
                        );
                        status_badge(
                            ui,
                            driver_status(&task.driver_state),
                            &task.driver_state,
                            cx,
                        );
                    });
            });
            // Driver detail line — `px-8 pb-1 text-2xs muted/70`
            // (text-2xs is 11px/16px).
            if let Some(detail) = &task.driver_detail {
                if !detail.is_empty() {
                    ui.column().w_fill().px(32.0).pb(4.0).children(|ui| {
                        ui.column()
                            .h(16.0)
                            .items_start()
                            .justify_center()
                            .children(|ui| {
                                muted_text_alpha(ui, &format!("driver: {detail}"), cx);
                            });
                    });
                }
            }
        });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

/// `AutomationsSurfaceFixture` — seeded-state render of the real
/// surface chrome (see module docs for the recorded diffs).
pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let status_kind = prop_str(props, "status").unwrap_or("ready");
    let tasks: Vec<Task> = jarr(props, "tasks").iter().map(parse_task).collect();

    // `DialogPanel` → `p-6 space-y-4` scroll container.
    ui.column().w_fill().p(24.0).gap(16.0).children(|ui| {
        // SurfacePanelHeader chrome, hand-rolled: the Web h2 is a
        // block-level box filling the header column (w≈959), and
        // text-sm/text-xs carry 20px/16px CSS line boxes. Reconcile
        // stays hidden — `cap` is unprobed (undefined).
        let actions = vec![Node::Component {
            component: "src/components/ui/button.tsx#Button".to_string(),
            props: Some(json!({
                "size": "icon-xs",
                "variant": "ghost",
                "aria-label": "Refresh automations",
            })),
            children: vec![Node::Component {
                component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
                props: Some(json!({ "size": "sm", "refreshing": false })),
                children: vec![],
            }],
        }];
        ui.row()
            .w_fill()
            .items_start()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                // Web column is `flex min-w-0 flex-col` — it hugs
                // max-content (the one-line description ≈959px), not
                // flex-1; the block h2 then fills that width.
                ui.column().min_w(0.0).gap(2.0)
                    .children(|ui| {
                        surface(ui, Role::Heading, "Automations", true, false, |ui| {
                            ui.column()
                                .h(20.0)
                                .items_start()
                                .justify_center()
                                .children(|ui| {
                                    drop(
                                        ui.text("Automations")
                                            .text_size(14.0)
                                            .font_medium()
                                            .text_color(cx.tokens.foreground),
                                    );
                                });
                        });
                        ui.column().h(16.0).items_start().justify_center().children(|ui| {
                            drop(
                                ui.text(
                                    "Scheduled and event-triggered agent tasks from the rebuildup.automations plugin. Lifecycle actions go through plugin_call; drivers (OS scheduler/watch) run on the host.",
                                )
                                .text_size(12.0)
                                .text_color(cx.tokens.muted_foreground),
                            );
                        });
                    });
                ui.row().items_center().gap(4.0).children(|ui| {
                    for node in &actions {
                        render_node(ui, node, cx, false);
                    }
                });
            });

        if status_kind == "unavailable" {
            let reason = prop_str(props, "unavailableReason").unwrap_or("not_installed");
            let label = match reason {
                "not_installed" => "automations plugin not installed",
                "disabled" => "automations plugin disabled",
                "incompatible" => "automations contract incompatible",
                "unreachable" => "automations host unreachable",
                _ => "automations unavailable",
            };
            let detail = prop_str(props, "unavailableDetail").unwrap_or("");
            let mut line = label.to_string();
            if !detail.is_empty() {
                line.push_str(" — ");
                line.push_str(detail);
            }
            // Fixture tasks are always empty on unavailable — the
            // "(showing last known tasks)" suffix cannot render.
            surface_layout::render_note(ui, &json!({}), &[text_node(&line)], cx);
        }

        if status_kind == "ready" && tasks.is_empty() {
            surface_layout::render_surface_empty(
                ui,
                &json!({ "title": "No scheduled tasks" }),
                &[],
                cx,
            );
        }

        if !tasks.is_empty() {
            // `flex flex-col gap-1` task list.
            ui.column().w_fill().gap(4.0).children(|ui| {
                for task in &tasks {
                    task_row(ui, task, cx);
                }
            });
        }
    });
}

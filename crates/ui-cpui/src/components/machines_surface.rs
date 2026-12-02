//! CPUI port of `src/components/MachinesSurface.tsx` (issue #939) —
//! `machines.surface` slice, mounted through `MachinesSurfaceFixture`.
//!
//! The fixture props are a JSON-safe stand-in for the seeded
//! `MachinesMachineState`: `MachinesSurfaceFixture` (web) writes the
//! module store, while this port reads the same props directly — the
//! CPUI leg has no bridge/plugin store yet (#940). Probe/refresh
//! callbacks, the `probing`/`probingAll`/`probeError` transient state
//! and the `useEffect` auto-refresh are interaction-layer and recorded
//! as diffs; `formatTime`'s `toLocaleString` is locale-bound and renders
//! the ISO timestamp verbatim here.

use cpui::accesskit::Role;
use cpui::{Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::overlay::{prop_str, surface, text};
use super::{badge, button};

// ------------------------------------------------------------------
// prop helpers (same shapes as shell_rows.rs)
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
// fixture model
// ------------------------------------------------------------------

struct Probe {
    state: String,
    probed_at: Option<String>,
    reachable: Option<bool>,
    server_version: Option<String>,
    protocol: Option<f64>,
    plugin_surface: Option<String>,
    plugins: Vec<(String, String)>, // "id@version" display pairs
    plugins_empty: bool,
    plugin_surface_error: Option<String>,
    error_kind: Option<String>,
    error: Option<String>,
}

struct FixtureMachine {
    id: String,
    label: Option<String>,
    target: Option<String>,
    session: Option<String>,
    enabled: bool,
    selected: bool,
    probe: Option<Probe>,
}

fn parse_probe(v: &Value) -> Probe {
    let plugins = jget(v, "plugins");
    let plugin_pairs: Vec<(String, String)> = plugins
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    let id = jstr(p, "id").or_else(|| jstr(p, "name")).unwrap_or("?");
                    let ver = jstr(p, "version").unwrap_or("");
                    if ver.is_empty() {
                        (id.to_string(), String::new())
                    } else {
                        (id.to_string(), format!("@{ver}"))
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Probe {
        state: jstr(v, "state").unwrap_or("unknown").to_string(),
        probed_at: jstr(v, "probedAt").map(str::to_string),
        reachable: v.get("reachable").and_then(Value::as_bool),
        server_version: jstr(v, "serverVersion").map(str::to_string),
        protocol: jnum(v, "protocol"),
        plugin_surface: jstr(v, "pluginSurface").map(str::to_string),
        plugins: plugin_pairs,
        plugins_empty: plugins.map(|p| p.as_array().map(|a| a.is_empty()).unwrap_or(false))
            == Some(true),
        plugin_surface_error: jstr(v, "pluginSurfaceError").map(str::to_string),
        error_kind: jstr(v, "errorKind").map(str::to_string),
        error: jstr(v, "error").map(str::to_string),
    }
}

fn parse_machine(v: &Value) -> FixtureMachine {
    FixtureMachine {
        id: jstr(v, "id").unwrap_or("").to_string(),
        label: jstr(v, "label").map(str::to_string),
        target: jstr(v, "target").map(str::to_string),
        session: jstr(v, "session").map(str::to_string),
        enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        selected: jbool(v, "selected"),
        probe: jget(v, "probe").filter(|p| !p.is_null()).map(parse_probe),
    }
}

// ------------------------------------------------------------------
// small painters
// ------------------------------------------------------------------

/// `text-2xs` (11px) muted line.
fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 11.0, cx.tokens.muted_foreground);
}

/// `StatusBadge size="sm"` — reuses the badge port; children are a
/// single text run like the Web call sites.
fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

/// `Button size="xs" variant="ghost"` with optional leading icon node.
fn ghost_xs_button(ui: &mut Ui<'_>, cx: &mut MountCx, aria: Option<&str>, children: Vec<Node>) {
    let mut props = json!({ "size": "xs", "variant": "ghost" });
    if let Some(a) = aria {
        props["aria-label"] = json!(a);
    }
    button::render(ui, &props, &children, cx);
}

fn text_node(s: &str) -> Node {
    Node::Text {
        text: s.to_string(),
    }
}

fn icon_node() -> Node {
    Node::Component {
        component: "src/components/ui/refresh-icon.tsx#RefreshIcon".to_string(),
        props: Some(json!({ "size": "sm", "refreshing": false })),
        children: vec![],
    }
}

// ------------------------------------------------------------------
// sections
// ------------------------------------------------------------------

fn probe_status(state: &str) -> &'static str {
    match state {
        "ok" => "ok",
        "unreachable" | "error" => "error",
        "unsupported_remote" | "disabled" => "warning",
        _ => "neutral",
    }
}

fn plugin_surface_status(surface: Option<&str>) -> &'static str {
    match surface {
        Some("supported") => "ok",
        Some("unsupported") => "warning",
        _ => "neutral",
    }
}

/// `ProbeBlock` — bordered muted card with the two meta rows.
fn probe_block(ui: &mut Ui<'_>, probe: Option<&Probe>, cx: &mut MountCx) {
    let t = cx.tokens;
    match probe {
        None => {
            ui.column().w_fill().children(|ui| {
                muted_text(
                    ui,
                    "never probed by this plugin — run Probe to check reachability",
                    cx,
                );
            });
        }
        Some(p) => {
            ui.column()
                .w_fill()
                .gap(4.0)
                .rounded(6.0)
                .border(1.0, t.border.alpha(0.5))
                .bg(t.muted.alpha(0.3))
                .px(8.0)
                .py(6.0)
                .children(|ui| {
                    // Row 1: state badge + probed/version/protocol/reachable.
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap_x(12.0)
                        .gap_y(4.0)
                        .children(|ui| {
                            status_badge(ui, probe_status(&p.state), &p.state, cx);
                            if let Some(at) = &p.probed_at {
                                muted_text(ui, &format!("probed {at}"), cx);
                            }
                            if let Some(v) = &p.server_version {
                                muted_text(ui, &format!("herdr {v}"), cx);
                            }
                            if let Some(n) = p.protocol {
                                muted_text(ui, &format!("protocol {n}"), cx);
                            }
                            if let Some(r) = p.reachable {
                                muted_text(ui, if r { "reachable" } else { "unreachable" }, cx);
                            }
                        });
                    // Row 2: plugin surface + plugins + surface error.
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap_x(12.0)
                        .gap_y(4.0)
                        .children(|ui| {
                            muted_text(ui, "plugin surface", cx);
                            status_badge(
                                ui,
                                plugin_surface_status(p.plugin_surface.as_deref()),
                                p.plugin_surface.as_deref().unwrap_or("unknown"),
                                cx,
                            );
                            if p.plugins_empty {
                                muted_text(ui, "no remote plugins reported", cx);
                            } else {
                                for (id, ver) in &p.plugins {
                                    // font-mono muted-foreground/80 — mono diff recorded.
                                    text(
                                        ui,
                                        &format!("{id}{ver}"),
                                        11.0,
                                        cx.tokens.muted_foreground.alpha(0.8),
                                    );
                                }
                            }
                            if let Some(err) = &p.plugin_surface_error {
                                muted_text(ui, err, cx);
                            }
                        });
                    if p.error_kind.is_some() || p.error.is_some() {
                        let line = format!(
                            "{}{}",
                            p.error_kind
                                .as_ref()
                                .map(|k| format!("[{k}] "))
                                .unwrap_or_default(),
                            p.error.clone().unwrap_or_default()
                        );
                        muted_text(ui, &line, cx);
                    }
                });
        }
    }
}

/// `MachineRow` — bordered card: title row + meta row + probe block.
fn machine_row(ui: &mut Ui<'_>, m: &FixtureMachine, can_probe: bool, cx: &mut MountCx) {
    let t = cx.tokens;
    ui.column()
        .w_fill()
        .gap(4.0)
        .rounded(6.0)
        .border(1.0, t.border.alpha(0.6))
        .px(8.0)
        .py(6.0)
        .children(|ui| {
            // Title row: label ?? id, badges, Probe button.
            ui.row()
                .w_fill()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    let title = m.label.clone().unwrap_or_else(|| m.id.clone());
                    ui.row()
                        .min_w(0.0)
                        .w(Sizing::FILL)
                        .overflow_hidden()
                        .items_center()
                        .children(|ui| {
                            text(ui, &title, 12.0, t.foreground);
                        });
                    if m.selected {
                        status_badge(ui, "info", "selected", cx);
                    }
                    if !m.enabled {
                        status_badge(ui, "neutral", "disabled", cx);
                    }
                    if can_probe {
                        ghost_xs_button(ui, cx, None, vec![text_node("Probe")]);
                    }
                });
            // Meta row: mono id + target + session.
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap_x(12.0)
                .gap_y(2.0)
                .children(|ui| {
                    muted_text(ui, &m.id, cx);
                    if let Some(target) = &m.target {
                        muted_text(ui, &format!("→ {target}"), cx);
                    }
                    if let Some(session) = &m.session {
                        muted_text(ui, &format!("session {session}"), cx);
                    }
                });
            probe_block(ui, m.probe.as_ref(), cx);
        });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

/// `MachinesSurfaceFixture` — seeded-state render of the real
/// surface chrome (see module docs for the recorded diffs).
pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let status_kind = prop_str(props, "status").unwrap_or("ready");
    let machines: Vec<FixtureMachine> = jget(props, "machines")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(parse_machine).collect())
        .unwrap_or_default();
    // `machines: null` in the fixture means "list fetch failed" → the
    // Web leg renders "machine list unavailable on this host".
    let list_missing = props.get("machines").map(|m| m.is_null()).unwrap_or(false);
    let can_probe = status_kind == "ready"
        && props
            .get("supportsProbe")
            .and_then(Value::as_bool)
            .unwrap_or(true);
    let notes: Vec<String> = jarr(props, "notes")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();

    // `overflow-y-auto p-3` scroll container (p-3 = 12px).
    ui.column().w_fill().p(12.0).children(|ui| {
        // Header: description + action buttons.
        ui.row()
            .w_fill()
            .items_start()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.column()
                    .min_w(0.0)
                    .w(Sizing::FILL)
                    // Web `<p class="text-2xs">` wraps to two lines
                    // (h=33) at the panel width; CPUI text keeps a
                    // single-line box, so the block height is pinned
                    // to keep the section below aligned (recorded
                    // approximation, same as textgen's header).
                    .h(33.0)
                    .children(|ui| {
                        muted_text(
                            ui,
                            "Saved machines from the rebuildup.machines plugin — read-only inventory of reachability, remote herdr version/protocol, and remote plugin surface. Lifecycle stays with herdr machine …; probe is an explicit on-demand SSH check and can be slow.",
                            cx,
                        );
                    });
                ui.row()
                    .items_center()
                    .gap(4.0)
                    .children(|ui| {
                        if can_probe && !machines.is_empty() {
                            ghost_xs_button(ui, cx, None, vec![text_node("Probe all")]);
                        }
                        ghost_xs_button(
                            ui,
                            cx,
                            Some("Refresh machines"),
                            vec![icon_node(), text_node("Refresh")],
                        );
                    });
            });

        // Status line: loading is unreachable through the fixture
        // (a seeded "loading" state would trigger the live refresh);
        // unavailable renders the reason verbatim.
        if status_kind == "unavailable" {
            let reason = prop_str(props, "unavailableReason").unwrap_or("not_installed");
            let label = match reason {
                "not_installed" => "machines plugin not installed",
                "disabled" => "machines plugin disabled",
                "incompatible" => "machines contract incompatible",
                "unreachable" => "machines host unreachable",
                _ => "machines unavailable",
            };
            let detail = prop_str(props, "unavailableDetail").unwrap_or("");
            let mut line = label.to_string();
            if !detail.is_empty() {
                line.push_str(" — ");
                line.push_str(detail);
            }
            if !list_missing {
                line.push_str(" (showing last known list)");
            }
            ui.column()
                .w_fill()
                .items_center()
                .py(16.0)
                .children(|ui| {
                    text(ui, &line, 12.0, t.muted_foreground);
                });
        }

        if let Some(err) = prop_str(props, "listError") {
            if !err.is_empty() {
                muted_text(ui, &format!("list failed: {err}"), cx);
            }
        }

        // Content block (`mt-3 flex flex-col gap-3`).
        if status_kind == "ready" || !list_missing {
            ui.column()
                .w_fill()
                .pt(12.0)
                .gap(12.0)
                .children(|ui| {
                    if list_missing {
                        ui.column()
                            .w_fill()
                            .items_center()
                            .py(16.0)
                            .children(|ui| {
                                text(
                                    ui,
                                    "machine list unavailable on this host",
                                    12.0,
                                    t.muted_foreground,
                                );
                            });
                        return;
                    }
                    // "Saved machines" section.
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        // h3 `uppercase tracking-wide` — paint uppercase,
                        // semantic label keeps the textContent case.
                        let heading_label =
                            format!("Saved machines ({} on this host)", machines.len());
                        surface(ui, Role::Heading, &heading_label, true, false, |ui| {
                            text(
                                ui,
                                &heading_label.to_uppercase(),
                                11.0,
                                t.muted_foreground,
                            );
                        });
                        if machines.is_empty() {
                            muted_text(
                                ui,
                                "no saved machines — add them with herdr machine add …",
                                cx,
                            );
                        } else {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                for m in &machines {
                                    machine_row(ui, m, can_probe, cx);
                                }
                            });
                        }
                    });
                    // "Contract notes" section.
                    if !notes.is_empty() {
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            surface(ui, Role::Heading, "Contract notes", true, false, |ui| {
                                text(ui, "CONTRACT NOTES", 11.0, t.muted_foreground);
                            });
                            for note in &notes {
                                text(ui, note, 11.0, t.muted_foreground.alpha(0.8));
                            }
                        });
                    }
                    // Footer contract line — the `(status) · plugin …`
                    // clause renders only when a capability doc exists
                    // (status ready); unavailable shows the bare contract.
                    let mut footer = if status_kind == "ready" {
                        let contract = prop_str(props, "contract")
                            .unwrap_or("herdr-plugins.machines/v1");
                        let contract_status =
                            prop_str(props, "contractStatus").unwrap_or("draft");
                        let version = prop_str(props, "version").unwrap_or("0.9.0");
                        format!(
                            "contract {contract} ({contract_status}) · plugin rebuildup.machines v{version}"
                        )
                    } else {
                        "contract herdr-plugins.machines/v1".to_string()
                    };
                    if let Some(gen) = prop_str(props, "generatedAt") {
                        footer.push_str(&format!(" · list reported {gen}"));
                    }
                    ui.column().w_fill().children(|ui| {
                        muted_text(ui, &footer, cx);
                        if let Some(sf) = prop_str(props, "stateFile") {
                            text(
                                ui,
                                &format!("state: {sf}"),
                                11.0,
                                t.muted_foreground.alpha(0.7),
                            );
                        }
                    });
                });
        }
    });
}

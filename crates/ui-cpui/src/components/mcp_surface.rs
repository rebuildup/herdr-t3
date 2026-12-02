//! CPUI port of `src/components/McpSurface.tsx` (issue #939) —
//! `mcp.surface` slice, mounted through `McpSurfaceFixture`.
//!
//! The fixture props are a JSON-safe stand-in for the seeded
//! `McpMachineState.capability`: `McpSurfaceFixture` (web) writes the
//! module store, while this port reads the same props directly — the
//! CPUI leg has no bridge/plugin store yet (#940). The refresh
//! callback, `refreshing` spinner state and the loading auto-refresh
//! effect are interaction-layer and recorded as diffs; inline
//! `<code>`/`font-mono` styling flattens into the surrounding text
//! runs, and `toLocaleString`-free content renders verbatim.

use cpui::accesskit::Role;
use cpui::{Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::overlay::{prop_str, surface, text};
use super::{badge, button};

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

fn jarr<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

// ------------------------------------------------------------------
// fixture model
// ------------------------------------------------------------------

struct Cap {
    contract: String,
    contract_status: Option<String>,
    version: String,
    plugin: Option<String>,
    socket: Option<String>,
    session_resolution: Option<(Option<String>, Option<String>, Option<String>)>, // via/name/rule
    session: Option<(bool, Option<String>, Option<String>)>, // reachable/name/error
    access_levels: Option<AccessLevels>,
    negotiated_access: Option<String>,
    tools: Vec<Tool>,
    plugins: Vec<PluginEntry>,
    error_codes: Vec<String>,
    upstream_gaps: Vec<String>,
    remote: Option<(Option<String>, Option<String>, Option<String>)>, // status/tracking/note
    surfaces: Vec<(String, String)>,
    state_note: Option<String>,
}

struct AccessLevels {
    levels: Vec<String>,
    default_level: Option<String>,
    semantics: Option<String>,
    t3_mapping: Vec<(String, String)>,
}

struct Tool {
    name: String,
    access: Option<String>,
    read_only: bool,
    status: Option<String>,
    backs_onto: Option<String>,
}

struct PluginEntry {
    plugin: String,
    contract: Option<String>,
    available: bool,
    resolved_via: Option<String>,
    error: Option<String>,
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

fn parse_cap(v: &Value) -> Cap {
    let sr = jget(v, "sessionResolution");
    let session = jget(v, "session");
    let al = jget(v, "accessLevels");
    let remote = jget(v, "remote");
    Cap {
        contract: jstr(v, "contract")
            .unwrap_or("herdr-plugins.mcp/v1")
            .to_string(),
        contract_status: jstr(v, "contractStatus").map(str::to_string),
        version: jstr(v, "version").unwrap_or("0.9.0").to_string(),
        plugin: jstr(v, "plugin").map(str::to_string),
        socket: jstr(v, "socket").map(str::to_string),
        session_resolution: sr.filter(|s| !s.is_null()).map(|s| {
            (
                jstr(s, "resolvedVia").map(str::to_string),
                jstr(s, "sessionName").map(str::to_string),
                jstr(s, "rule").map(str::to_string),
            )
        }),
        session: session.filter(|s| !s.is_null()).map(|s| {
            (
                jbool(s, "reachable"),
                jstr(s, "sessionName").map(str::to_string),
                jstr(s, "error").map(str::to_string),
            )
        }),
        access_levels: al.filter(|a| !a.is_null()).map(|a| AccessLevels {
            levels: str_list(jget(a, "levels")),
            default_level: jstr(a, "defaultLevel").map(str::to_string),
            semantics: jstr(a, "semantics").map(str::to_string),
            t3_mapping: jget(a, "t3Mapping")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect()
                })
                .unwrap_or_default(),
        }),
        negotiated_access: jstr(v, "negotiatedAccessLevel").map(str::to_string),
        tools: jarr(v, "tools")
            .iter()
            .map(|t| Tool {
                name: jstr(t, "name").unwrap_or("").to_string(),
                access: jstr(t, "access").map(str::to_string),
                read_only: jbool(t, "readOnly"),
                status: jstr(t, "status").map(str::to_string),
                backs_onto: jstr(t, "backsOnto").map(str::to_string),
            })
            .collect(),
        plugins: jarr(v, "plugins")
            .iter()
            .map(|p| PluginEntry {
                plugin: jstr(p, "plugin").unwrap_or("").to_string(),
                contract: jstr(p, "contract").map(str::to_string),
                available: jbool(p, "available"),
                resolved_via: jstr(p, "resolvedVia").map(str::to_string),
                error: jstr(p, "error").map(str::to_string),
            })
            .collect(),
        error_codes: str_list(jget(v, "errorCodes")),
        upstream_gaps: str_list(jget(v, "upstreamGaps")),
        remote: remote.filter(|r| !r.is_null()).map(|r| {
            (
                jstr(r, "status").map(str::to_string),
                jstr(r, "tracking").map(str::to_string),
                jstr(r, "note").map(str::to_string),
            )
        }),
        surfaces: jget(v, "surfaces")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
            .unwrap_or_default(),
        state_note: jstr(v, "stateNote").map(str::to_string),
    }
}

// ------------------------------------------------------------------
// small painters (same conventions as machines_surface.rs)
// ------------------------------------------------------------------

fn muted_text(ui: &mut Ui<'_>, s: &str, cx: &MountCx) {
    text(ui, s, 11.0, cx.tokens.muted_foreground);
}

fn status_badge(ui: &mut Ui<'_>, status: &str, label: &str, cx: &mut MountCx) {
    let props = json!({ "status": status, "size": "sm" });
    let children = [Node::Text {
        text: label.to_string(),
    }];
    badge::render_status(ui, &props, &children, cx);
}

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

fn access_status(access: Option<&str>) -> &'static str {
    match access {
        Some("read-only") => "ok",
        Some("supervised") => "warning",
        Some("full") => "error",
        _ => "neutral",
    }
}

fn tool_status(status: Option<&str>) -> &'static str {
    match status {
        Some("implemented") | Some("stable") => "ok",
        Some("not_implemented") => "warning",
        None => "neutral",
        _ => "info",
    }
}

/// `h3.text-2xs.font-medium.uppercase` — paint uppercase, keep the
/// textContent label on the semantic surface. text-2xs is 11px/16px.
fn section_heading(ui: &mut Ui<'_>, label: &str, cx: &MountCx) {
    surface(ui, Role::Heading, label, true, false, |ui| {
        ui.column().h(16.0).children(|ui| {
            drop(
                ui.text(label.to_uppercase())
                    .text_size(11.0)
                    .font_medium()
                    .text_color(cx.tokens.muted_foreground),
            );
        });
    });
}

fn card(ui: &mut Ui<'_>, cx: &mut MountCx, build: impl FnOnce(&mut Ui<'_>, &mut MountCx)) {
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

// ------------------------------------------------------------------
// sections
// ------------------------------------------------------------------

fn session_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    // Web `<section className="flex flex-col gap-1.5">`: 6px between the
    // heading and the card; the parent column supplies the 16px section gap.
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Session target", cx);
        card(ui, cx, |ui, cx| {
        ui.column().w_fill().gap(2.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap_x(12.0)
                .gap_y(4.0)
                .children(|ui| {
                    if let Some((via, name, _)) = &cap.session_resolution {
                        if let Some(v) = via {
                            muted_text(ui, "resolved via", cx);
                            // font-mono span — flatten recorded.
                            muted_text(ui, v, cx);
                        }
                        if let Some(n) = name {
                            muted_text(ui, &format!("session {n}"), cx);
                        }
                    }
                    if let Some(sock) = &cap.socket {
                        muted_text(ui, sock, cx);
                    }
                    if let Some((reachable, sname, _)) = &cap.session {
                        status_badge(
                            ui,
                            if *reachable { "ok" } else { "error" },
                            if *reachable { "reachable" } else { "unreachable" },
                            cx,
                        );
                        if let Some(n) = sname {
                            muted_text(ui, &format!("live session {n}"), cx);
                        }
                    }
                });
            if let Some((_, _, err)) = &cap.session {
                if let Some(e) = err {
                    // truncate muted-foreground/70
                    muted_text(ui, e, cx);
                }
            }
            if let Some((_, _, rule)) = &cap.session_resolution {
                if let Some(r) = rule {
                    muted_text(ui, r, cx);
                }
            }
            let negotiated = cap
                .negotiated_access
                .clone()
                .unwrap_or_else(|| "read-only".to_string());
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(4.0)
                .children(|ui| {
                    muted_text(ui, "negotiated for this probe:", cx);
                    status_badge(ui, access_status(Some(&negotiated)), &negotiated, cx);
                    muted_text(
                        ui,
                        "— each MCP client negotiates its own level via --access-level at serve time",
                        cx,
                    );
                });
        });
    });
    });
}

fn access_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let Some(al) = &cap.access_levels else { return };
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Access levels", cx);
        card(ui, cx, |ui, cx| {
            ui.column().w_fill().gap(4.0).children(|ui| {
                ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                    for level in &al.levels {
                        let label = if al.default_level.as_deref() == Some(level.as_str()) {
                            format!("{level} (default)")
                        } else {
                            level.clone()
                        };
                        muted_text(ui, &label, cx);
                    }
                });
                if let Some(sem) = &al.semantics {
                    muted_text(ui, sem, cx);
                }
                if !al.t3_mapping.is_empty() {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap_x(12.0)
                        .gap_y(2.0)
                        .children(|ui| {
                            muted_text(ui, "t3 mapping:", cx);
                            for (level, mode) in &al.t3_mapping {
                                muted_text(ui, &format!("{level} → {mode}"), cx);
                            }
                        });
                }
            });
        });
    });
}

fn tools_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let heading = format!(
        "Tool table ({} tools — served inside `mcp serve`, never invoked here)",
        cap.tools.len()
    );
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, &heading, cx);
        if cap.tools.is_empty() {
            muted_text(ui, "no tools advertised", cx);
            return;
        }
        ui.column().w_fill().gap(4.0).children(|ui| {
            for tool in &cap.tools {
                card(ui, cx, |ui, cx| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .w(Sizing::FILL)
                                    .overflow_hidden()
                                    .items_center()
                                    .children(|ui| {
                                        muted_text(ui, &tool.name, cx);
                                    });
                                status_badge(
                                    ui,
                                    access_status(tool.access.as_deref()),
                                    tool.access.as_deref().unwrap_or("?"),
                                    cx,
                                );
                                // Skip the duplicate when access already
                                // reads "read-only" (issue #480).
                                if tool.read_only && tool.access.as_deref() != Some("read-only") {
                                    status_badge(ui, "neutral", "read-only", cx);
                                }
                                status_badge(
                                    ui,
                                    tool_status(tool.status.as_deref()),
                                    tool.status.as_deref().unwrap_or("unknown"),
                                    cx,
                                );
                            });
                        if let Some(backs) = &tool.backs_onto {
                            muted_text(ui, &format!("→ {backs}"), cx);
                        }
                    });
                });
            }
        });
    });
}

fn plugins_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Sibling plugin availability", cx);
        if cap.plugins.is_empty() {
            muted_text(ui, "the plugin reports no sibling contracts", cx);
            return;
        }
        ui.column().w_fill().gap(4.0).children(|ui| {
            for entry in &cap.plugins {
                card(ui, cx, |ui, cx| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                ui.row()
                                    .min_w(0.0)
                                    .w(Sizing::FILL)
                                    .overflow_hidden()
                                    .items_center()
                                    .children(|ui| {
                                        muted_text(ui, &entry.plugin, cx);
                                    });
                                status_badge(
                                    ui,
                                    if entry.available { "ok" } else { "warning" },
                                    if entry.available {
                                        "available"
                                    } else {
                                        "unavailable"
                                    },
                                    cx,
                                );
                                if let Some(via) = &entry.resolved_via {
                                    muted_text(ui, &format!("via {via}"), cx);
                                }
                            });
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .gap_x(12.0)
                            .gap_y(2.0)
                            .children(|ui| {
                                if let Some(contract) = &entry.contract {
                                    muted_text(ui, contract, cx);
                                }
                                if let Some(err) = &entry.error {
                                    muted_text(ui, err, cx);
                                }
                            });
                    });
                });
            }
        });
    });
}

fn diagnostics_section(ui: &mut Ui<'_>, cap: &Cap, cx: &mut MountCx) {
    let has_content = !cap.surfaces.is_empty()
        || cap.remote.is_some()
        || cap.state_note.is_some()
        || !cap.upstream_gaps.is_empty()
        || !cap.error_codes.is_empty();
    if !has_content {
        return;
    }
    ui.column().w_fill().gap(6.0).children(|ui| {
        section_heading(ui, "Diagnostics", cx);
        card(ui, cx, |ui, cx| {
            ui.column().w_fill().gap(4.0).children(|ui| {
                if !cap.surfaces.is_empty() {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap_x(12.0)
                        .gap_y(4.0)
                        .children(|ui| {
                            muted_text(ui, "surfaces:", cx);
                            for (name, status) in &cap.surfaces {
                                status_badge(
                                    ui,
                                    tool_status(Some(status)),
                                    &format!("{name}: {status}"),
                                    cx,
                                );
                            }
                        });
                }
                if let Some((status, tracking, note)) = &cap.remote {
                    let mut line = format!(
                        "remote: {}",
                        status.clone().unwrap_or_else(|| "excluded".to_string())
                    );
                    if let Some(t) = tracking {
                        line.push_str(&format!(" (tracking {t})"));
                    }
                    if let Some(n) = note {
                        line.push_str(&format!(" — {n}"));
                    }
                    muted_text(ui, &line, cx);
                }
                if let Some(note) = &cap.state_note {
                    muted_text(ui, note, cx);
                }
                if !cap.upstream_gaps.is_empty() {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        muted_text(ui, "upstream gaps:", cx);
                        for gap in &cap.upstream_gaps {
                            muted_text(ui, gap, cx);
                        }
                    });
                }
                if !cap.error_codes.is_empty() {
                    muted_text(
                        ui,
                        &format!("error codes: {}", cap.error_codes.join(", ")),
                        cx,
                    );
                }
            });
        });
    });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

/// `McpSurfaceFixture` — seeded-state render of the real surface
/// chrome (see module docs for the recorded diffs).
pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let status_kind = prop_str(props, "status").unwrap_or("ready");
    let cap: Option<Cap> = jget(props, "capability")
        .filter(|c| !c.is_null())
        .map(parse_cap);

    // `overflow-y-auto p-3` scroll container (p-3 = 12px).
    ui.column().w_fill().p(12.0).children(|ui| {
        // Header: description + Refresh button.
        ui.row()
            .w_fill()
            .items_start()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.column()
                    .min_w(0.0)
                    .w(Sizing::FILL)
                    .children(|ui| {
                        muted_text(
                            ui,
                            "MCP diagnostics from the rebuildup.mcp plugin — the local stdio MCP server that exposes herdr sessions and sibling plugin contracts to outside MCP clients. Read-only: serve is never spawned and MCP tools are never invoked here; access levels are negotiated per client at serve time.",
                            cx,
                        );
                    });
                ghost_xs_button(
                    ui,
                    cx,
                    Some("Refresh mcp"),
                    vec![icon_node(), text_node("Refresh")],
                );
            });

        // Status lines.
        if status_kind == "unavailable" {
            let reason = prop_str(props, "unavailableReason").unwrap_or("not_installed");
            let label = match reason {
                "not_installed" => "mcp plugin not installed",
                "disabled" => "mcp plugin disabled",
                "incompatible" => "mcp contract incompatible",
                "unreachable" => "mcp host unreachable",
                _ => "mcp unavailable",
            };
            let detail = prop_str(props, "unavailableDetail").unwrap_or("");
            let mut line = label.to_string();
            if !detail.is_empty() {
                line.push_str(" — ");
                line.push_str(detail);
            }
            if cap.is_some() {
                line.push_str(" (showing last known capability)");
            }
            ui.column()
                .w_fill()
                .items_center()
                .py(16.0)
                .children(|ui| {
                    text(ui, &line, 12.0, t.muted_foreground);
                });
        }
        if let Some(err) = prop_str(props, "capabilityError") {
            if !err.is_empty() {
                text(ui, &format!("capability failed: {err}"), 11.0, t.destructive);
            }
        }

        // Content (`mt-3 flex flex-col gap-4`).
        if status_kind == "ready" || cap.is_some() {
            match &cap {
                Some(c) => {
                    ui.column()
                        .w_fill()
                        .pt(12.0)
                        .gap(16.0)
                        .children(|ui| {
                            session_section(ui, c, cx);
                            access_section(ui, c, cx);
                            tools_section(ui, c, cx);
                            plugins_section(ui, c, cx);
                            diagnostics_section(ui, c, cx);
                            let mut footer = format!("contract {}", c.contract);
                            if let Some(cs) = &c.contract_status {
                                footer.push_str(&format!(" ({cs})"));
                            }
                            footer.push_str(&format!(
                                " · plugin {} v{}",
                                c.plugin.as_deref().unwrap_or("rebuildup.mcp"),
                                if c.version.is_empty() { "?" } else { &c.version }
                            ));
                            muted_text(ui, &footer, cx);
                        });
                }
                None => {
                    ui.column()
                        .w_fill()
                        .items_center()
                        .py(16.0)
                        .children(|ui| {
                            text(
                                ui,
                                "capability document unavailable on this host",
                                12.0,
                                t.muted_foreground,
                            );
                        });
                }
            }
        }
    });
}

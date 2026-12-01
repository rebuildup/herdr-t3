//! CPUI port of `src/components/ConversationsSurface.tsx` (issue #939)
//! — `conversations.surface` slice, mounted through
//! `ConversationsSurfaceFixture`.
//!
//! The fixture props are a JSON-safe stand-in for the seeded
//! `ConversationsMachineState`: `ConversationsSurfaceFixture` (web)
//! writes the module store via `seedConversationsStateForStory`, while
//! this port reads the same props directly — the CPUI leg has no
//! bridge/plugin store yet (#940). The capability probe (`cap`)
//! resolves through `plugin_call` and cannot be seeded, so fixture
//! renders always show probe-in-flight chrome: no Index now button and
//! `showEnabled=false` (recorded diff). `formatTime`'s `toLocaleString`
//! is locale-bound and renders the ISO timestamp verbatim here;
//! manifests keep `last_event_at: null` so both legs read "last —".
//! Session expansion/`SessionHistory` fetching, search submission and
//! all callbacks are interaction-layer (#940).

use cpui::accesskit::Role;
use cpui::{IconName, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};
use crate::tokens::RADIUS;

use super::overlay::{prop_str, surface};
use super::{badge, button, surface as surface_layout};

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
// fixture model (mirrors sessionFromFixture defaults in the .tsx)
// ------------------------------------------------------------------

struct Session {
    provider: String,
    session_id: String,
    cwd: Option<String>,
    status: String,
    error: Option<String>,
    stale: bool,
    stale_reason: Option<String>,
    event_count: Option<f64>,
    last_event_at: Option<String>,
    transcript_present: Option<bool>,
    pane_id: Option<String>,
}

fn parse_session(v: &Value) -> Session {
    let identity = jget(v, "identity").cloned().unwrap_or(Value::Null);
    let live = jget(v, "live").cloned().unwrap_or(Value::Null);
    Session {
        provider: jstr(v, "provider").unwrap_or("claude").to_string(),
        session_id: jstr(v, "session_id").unwrap_or("").to_string(),
        cwd: jstr(v, "cwd").map(str::to_string),
        status: jstr(v, "status").unwrap_or("ok").to_string(),
        error: jstr(v, "error").map(str::to_string),
        stale: jbool(v, "stale"),
        stale_reason: jstr(v, "stale_reason").map(str::to_string),
        event_count: jnum(v, "event_count"),
        last_event_at: jstr(v, "last_event_at").map(str::to_string),
        transcript_present: v.get("transcript_present").and_then(Value::as_bool),
        // `identity?.pane_id ?? live?.pane_id`
        pane_id: jstr(&identity, "pane_id")
            .or_else(|| jstr(&live, "pane_id"))
            .map(str::to_string),
    }
}

// ------------------------------------------------------------------
// ported helpers (ConversationsSurface.tsx)
// ------------------------------------------------------------------

fn session_status(status: &str) -> &'static str {
    match status {
        "ok" => "ok",
        "missing" => "warning",
        "error" => "error",
        _ => "neutral",
    }
}

/// Concatenated textContent of the session disclosure button — same
/// order as the JSX children (provider, session id, cwd, events,
/// last, pane?, stale?, status?, transcript missing?).
fn session_label(s: &Session) -> String {
    let cwd = s.cwd.clone().unwrap_or_else(|| "unknown cwd".to_string());
    let events = match s.event_count {
        Some(n) => format!("{} event{}", fmt_count(n), if n == 1.0 { "" } else { "s" }),
        None => "? events".to_string(),
    };
    let last = match &s.last_event_at {
        // `formatTime` is locale-bound; manifests keep null → "—".
        Some(iso) => format!("last {iso}"),
        None => "last —".to_string(),
    };
    let mut label = format!("{}{}{}{}", s.provider, s.session_id, cwd, events);
    label.push_str(&last);
    if let Some(pane) = &s.pane_id {
        label.push_str(pane);
    }
    if s.stale {
        label.push_str("stale");
        if let Some(reason) = &s.stale_reason {
            label.push_str(&format!(": {reason}"));
        }
    }
    if s.status != "ok" {
        label.push_str(&s.status);
        if let Some(err) = &s.error {
            label.push_str(&format!(": {err}"));
        }
    }
    if s.transcript_present == Some(false) {
        label.push_str("transcript missing");
    }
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

fn glyph(ui: &mut Ui<'_>, name: IconName, size: f32, inset: f32, cx: &mut MountCx) {
    cx.assets_icon += 1;
    let color = cx.tokens.muted_foreground;
    ui.canvas(size, size).paint(move |p| {
        p.icon(
            name,
            Rect::new(inset, inset, size - inset * 2.0, size - inset * 2.0),
            color,
        );
    });
}

// ------------------------------------------------------------------
// search panel
// ------------------------------------------------------------------

/// `<Button size="sm" variant="secondary" disabled>` with the
/// `SearchIcon` glyph — hand-rolled from the same size/variant tables
/// because `button::render` cannot host a glyph child node.
fn search_button(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let spec = button::size_spec("sm");
    let look = button::variant_look("secondary", &cx.tokens, cx.dark);
    cx.assets_icon += 1;
    let icon_color = look.fg;
    ui.stack().disabled(true).children(|ui| {
        let mut row = ui
            .row()
            .h(spec.h)
            .px(spec.px)
            .gap(8.0)
            .rounded(RADIUS)
            .items_center()
            .justify_center()
            .opacity(0.64);
        if let Some(bg) = look.bg {
            row = row.bg(bg);
        }
        row.children(|ui| {
            ui.canvas(14.0, 14.0).paint(move |p| {
                p.icon(
                    IconName::Search,
                    Rect::new(1.0, 1.0, 12.0, 12.0),
                    icon_color,
                );
            });
            drop(
                ui.text("Search".to_string())
                    .text_size(spec.font)
                    .text_color(look.fg)
                    .font_medium(),
            );
        });
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .rounded(RADIUS)
            .aria_role(Role::Button)
            .aria_label("Search".to_string())
            .paint(|_| {});
    });
}

fn search_panel(ui: &mut Ui<'_>, cx: &mut MountCx) {
    // `flex flex-col gap-1 border-b border-border/60 px-2 py-2` —
    // the bottom hairline is a separate rule (no per-side border).
    ui.column().w_fill().children(|ui| {
        ui.column()
            .w_fill()
            .px(8.0)
            .py(8.0)
            .gap(4.0)
            .children(|ui| {
                // `<form>` — implicit role=form, label = textContent.
                surface(ui, Role::Form, "Search", true, false, |ui| {
                    ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                        // Input `size="sm" type="search"` — flex-1.
                        ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                            render_node(
                                ui,
                                &Node::Component {
                                    component: "src/components/ui/input.tsx#Input".to_string(),
                                    props: Some(json!({
                                        "size": "sm",
                                        "type": "search",
                                        "placeholder": "Search indexed transcripts…",
                                        "aria-label": "Search conversations",
                                    })),
                                    children: vec![],
                                },
                                cx,
                                true,
                            );
                        });
                        search_button(ui, cx);
                    });
                });
            });
        ui.column().w_fill().h(1.0).bg(cx.tokens.border.alpha(0.6));
    });
}

// ------------------------------------------------------------------
// session row
// ------------------------------------------------------------------

fn session_row(ui: &mut Ui<'_>, session: &Session, cx: &mut MountCx) {
    let border = cx.tokens.border.alpha(0.6);
    let label = session_label(session);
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
                        // ChevronDown `-rotate-90` collapsed → ChevronRight;
                        // MessagesSquare → Terminal approximation.
                        glyph(ui, IconName::ChevronRight, 12.0, 1.5, cx);
                        glyph(ui, IconName::Terminal, 14.0, 1.0, cx);
                        ui.column().min_w(0.0).w(Sizing::FILL).children(|ui| {
                            // Line 1: provider (text-2xs muted) +
                            // session id (text-sm medium), baseline.
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .h(20.0)
                                .items_baseline()
                                .gap(8.0)
                                .children(|ui| {
                                    drop(
                                        ui.text(session.provider.clone())
                                            .text_size(11.0)
                                            .text_color(cx.tokens.muted_foreground),
                                    );
                                    ui.row()
                                        .min_w(0.0)
                                        .w(Sizing::FILL)
                                        .overflow_hidden()
                                        .items_center()
                                        .children(|ui| {
                                            drop(
                                                ui.text(session.session_id.clone())
                                                    .text_size(14.0)
                                                    .font_medium()
                                                    .text_color(cx.tokens.foreground),
                                            );
                                        });
                                });
                            // Line 2: cwd + events + last + pane
                            // (text-2xs muted/70).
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
                                                &session
                                                    .cwd
                                                    .clone()
                                                    .unwrap_or_else(|| "unknown cwd".to_string()),
                                                cx,
                                            );
                                        });
                                    muted_text_alpha(
                                        ui,
                                        &match session.event_count {
                                            Some(n) => format!(
                                                "{} event{}",
                                                fmt_count(n),
                                                if n == 1.0 { "" } else { "s" }
                                            ),
                                            None => "? events".to_string(),
                                        },
                                        cx,
                                    );
                                    muted_text_alpha(
                                        ui,
                                        &match &session.last_event_at {
                                            Some(iso) => format!("last {iso}"),
                                            None => "last —".to_string(),
                                        },
                                        cx,
                                    );
                                    if let Some(pane) = &session.pane_id {
                                        muted_text_alpha(ui, pane, cx);
                                    }
                                });
                        });
                        // Trailing badges: stale, status, transcript.
                        if session.stale {
                            let badge_label = match &session.stale_reason {
                                Some(r) => format!("stale: {r}"),
                                None => "stale".to_string(),
                            };
                            status_badge(ui, "warning", &badge_label, cx);
                        }
                        if session.status != "ok" {
                            let badge_label = match &session.error {
                                Some(e) => format!("{}: {}", session.status, e),
                                None => session.status.clone(),
                            };
                            status_badge(ui, session_status(&session.status), &badge_label, cx);
                        }
                        if session.transcript_present == Some(false) {
                            status_badge(ui, "neutral", "transcript missing", cx);
                        }
                    });
            });
        });
}

// ------------------------------------------------------------------
// surface
// ------------------------------------------------------------------

/// `ConversationsSurfaceFixture` — seeded-state render of the real
/// surface chrome (see module docs for the recorded diffs).
pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let status_kind = prop_str(props, "status").unwrap_or("ready");
    let sessions: Vec<Session> = jarr(props, "sessions").iter().map(parse_session).collect();

    // `DialogPanel` → `p-6 space-y-4` scroll container.
    ui.column().w_fill().p(24.0).gap(16.0).children(|ui| {
        // SurfacePanelHeader chrome — same hand-rolled treatment as
        // automations_surface (block h2 + text-xs description).
        // Index now stays hidden — `cap` is unprobed (undefined).
        let actions = vec![Node::Component {
            component: "src/components/ui/button.tsx#Button".to_string(),
            props: Some(json!({
                "size": "icon-xs",
                "variant": "ghost",
                "aria-label": "Refresh conversations",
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
                ui.column().min_w(0.0).gap(2.0).children(|ui| {
                    surface(ui, Role::Heading, "Conversations", true, false, |ui| {
                        ui.column()
                            .h(20.0)
                            .items_start()
                            .justify_center()
                            .children(|ui| {
                                drop(
                                    ui.text("Conversations")
                                        .text_size(14.0)
                                        .font_medium()
                                        .text_color(cx.tokens.foreground),
                                );
                            });
                    });
                    ui.column().h(16.0).items_start().justify_center().children(|ui| {
                        drop(
                            ui.text(
                                "Indexed provider transcripts (claude/codex/opencode) from the rebuildup.conversations plugin. Reads go through plugin_call; Index now rescans transcripts on the host and can take a while — it writes only plugin state.",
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

        // SearchPanel — always rendered (query stays empty).
        search_panel(ui, cx);

        if status_kind == "unavailable" {
            let reason = prop_str(props, "unavailableReason").unwrap_or("not_installed");
            let label = match reason {
                "not_installed" => "conversations plugin not installed",
                "disabled" => "conversations plugin disabled",
                "incompatible" => "conversations contract incompatible",
                "unreachable" => "conversations host unreachable",
                _ => "conversations unavailable",
            };
            let detail = prop_str(props, "unavailableDetail").unwrap_or("");
            let mut line = label.to_string();
            if !detail.is_empty() {
                line.push_str(" — ");
                line.push_str(detail);
            }
            // Fixture sessions are always empty on unavailable — the
            // "(showing last known sessions)" suffix cannot render.
            surface_layout::render_note(ui, &json!({}), &[Node::Text { text: line }], cx);
        }

        if status_kind == "ready" && sessions.is_empty() {
            surface_layout::render_surface_empty(
                ui,
                &json!({
                    "title": "No indexed sessions",
                    "description": "Run Index now to scan provider transcripts.",
                }),
                &[],
                cx,
            );
        }

        if !sessions.is_empty() {
            // `flex flex-col gap-1` session list.
            ui.column().w_fill().gap(4.0).children(|ui| {
                for session in &sessions {
                    session_row(ui, session, cx);
                }
            });
        }
    });
}

//! CPUI ports of the product dialogs under `src/components/`
//! (issue #937): `RenameDialog`, `MachineDialog`,
//! `PaneDetailsDialog`, `PaneMessageDialog`, `PaneCopyDialog`.
//!
//! These are app-coupled components (rpc calls, effects, fetched
//! sections). The static mount reproduces the prop-driven render —
//! the same tree the Web leg paints before effects/fetches resolve.
//! RPC actions, focus management, candidate loading, fetched
//! sections and clipboard are not wired — recorded diffs. The
//! dialog frame delegates to the `ui/dialog` + `ui/input` +
//! `ui/button` ports by fabricating the equivalent manifest `Node`
//! tree; body copy uses layout/text nodes (muted/mono styling is a
//! recorded diff — manifest nodes carry no style props).

use cpui::Ui;
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

const DIALOG: &str = "src/components/ui/dialog.tsx";
const INPUT: &str = "src/components/ui/input.tsx";
const BUTTON: &str = "src/components/ui/button.tsx";
const SWITCH: &str = "src/components/ui/switch.tsx";

fn comp(path: &str, name: &str, props: Option<Value>, children: Vec<Node>) -> Node {
    Node::Component {
        component: format!("{path}#{name}"),
        props,
        children,
    }
}

fn txt(s: &str) -> Node {
    Node::Text {
        text: s.to_string(),
    }
}

fn jprops(p: &[(&str, Value)]) -> Option<Value> {
    Some(Value::Object(
        p.iter().map(|(k, v)| (k.to_string(), v.clone())).collect(),
    ))
}

fn str_prop<'a>(props: &'a Value, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str)
}

fn obj_prop<'a>(props: &'a Value, key: &str) -> Option<&'a Value> {
    props.get(key).filter(|v| v.is_object())
}

fn layout(kind: &str, gap: &str, children: Vec<Node>) -> Node {
    Node::Layout {
        layout: kind.to_string(),
        gap: Some(gap.to_string()),
        align: None,
        // Dialog body nodes mirror block-level Web divs — they fill the
        // panel width rather than sizing to content.
        fill: true,
        children,
    }
}

/// Shared scaffold: `DialogContent` > Header(Title+Description) +
/// Panel(body) + Footer(buttons) — the shape all five dialogs use.
fn render_frame(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    title: &str,
    desc: &str,
    body: Vec<Node>,
    footer: Vec<Node>,
) {
    render_frame_sized(ui, cx, title, desc, body, footer, None)
}

fn render_frame_sized(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    title: &str,
    desc: &str,
    body: Vec<Node>,
    footer: Vec<Node>,
    content_class: Option<&str>,
) {
    let content = comp(
        DIALOG,
        "DialogContent",
        content_class.and_then(|c| jprops(&[("className", json!(c))])),
        vec![
            comp(
                DIALOG,
                "DialogHeader",
                None,
                vec![
                    comp(DIALOG, "DialogTitle", None, vec![txt(title)]),
                    comp(DIALOG, "DialogDescription", None, vec![txt(desc)]),
                ],
            ),
            comp(DIALOG, "DialogPanel", None, body),
            comp(DIALOG, "DialogFooter", None, footer),
        ],
    );
    render_node(ui, &content, cx, false);
}

fn ghost_button(label: &str) -> Node {
    comp(
        BUTTON,
        "Button",
        jprops(&[("size", json!("sm")), ("variant", json!("ghost"))]),
        vec![txt(label)],
    )
}

fn action_button(label: &str, variant: Option<&str>) -> Node {
    let mut p = vec![("size", json!("sm"))];
    if let Some(v) = variant {
        p.push(("variant", json!(v)));
    }
    comp(BUTTON, "Button", jprops(&p), vec![txt(label)])
}

fn input_node(value: &str, placeholder: Option<&str>) -> Node {
    input_node_aria(value, placeholder, None, None)
}

fn input_node_aria(
    value: &str,
    placeholder: Option<&str>,
    aria: Option<&str>,
    size: Option<&str>,
) -> Node {
    let mut p = vec![("value", json!(value))];
    if let Some(ph) = placeholder {
        p.push(("placeholder", json!(ph)));
    }
    if let Some(a) = aria {
        p.push(("ariaLabel", json!(a)));
    }
    if let Some(sz) = size {
        p.push(("size", json!(sz)));
    }
    comp(INPUT, "Input", jprops(&p), vec![])
}

/// `RenameDialog` — title/desc interpolate `target.kind`; the input
/// seeds from `target.label`.
pub fn render_rename(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let Some(target) = obj_prop(props, "target") else {
        return;
    };
    let kind = str_prop(target, "kind").unwrap_or_default();
    let label = str_prop(target, "label").unwrap_or_default();
    render_frame(
        ui,
        cx,
        &format!("Rename {kind}"),
        &format!("Shown in the {kind} list and tab strip."),
        vec![input_node(label, None)],
        vec![ghost_button("Cancel"), action_button("Rename", None)],
    );
}

/// `MachineDialog` — `state.mode` selects add (3 inputs) / rename
/// (1 input seeded from `state.machine.label`) / remove (confirm
/// text); `state.machine` carries label/target for non-add modes.
pub fn render_machine(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let Some(state) = obj_prop(props, "state") else {
        return;
    };
    let mode = str_prop(state, "mode").unwrap_or_default();
    let machine = obj_prop(state, "machine");
    let (title, desc, action, destructive) = match mode {
        "add" => (
            "Add machine",
            "Save an SSH endpoint in herdr's machine registry. herdr machine add may ask for approval in your terminal.",
            "Add machine",
            false,
        ),
        "rename" => ("Rename machine", "The label shown in the sidebar and settings.", "Rename", false),
        "remove" => (
            "Remove machine",
            "Removes the saved SSH endpoint from herdr's registry. Running sessions are disconnected; panes on that machine are not killed.",
            "Remove",
            true,
        ),
        _ => return,
    };
    let body: Vec<Node> = match mode {
        "add" => vec![
            input_node_aria("", Some("Label (e.g. Workstation)"), Some("Machine label"), None),
            input_node_aria(
                "",
                Some("Target (user@host or ssh alias)"),
                Some("SSH target"),
                None,
            ),
            input_node_aria(
                "",
                Some("Remote session (optional)"),
                Some("Remote herdr session"),
                None,
            ),
        ],
        "rename" => {
            let label = machine.and_then(|m| str_prop(m, "label")).unwrap_or("");
            vec![input_node(label, None)]
        }
        _ => {
            let label = machine.and_then(|m| str_prop(m, "label")).unwrap_or("");
            let target = machine.and_then(|m| str_prop(m, "target")).unwrap_or("");
            let suffix = if target.is_empty() {
                String::new()
            } else {
                format!(" ({target})")
            };
            vec![layout(
                "column",
                "sm",
                vec![txt(&format!("Remove {label}{suffix}?"))],
            )]
        }
    };
    render_frame(
        ui,
        cx,
        title,
        desc,
        vec![layout("column", "md", body)],
        vec![
            ghost_button("Cancel"),
            action_button(
                action,
                if destructive {
                    Some("destructive")
                } else {
                    None
                },
            ),
        ],
    );
}

/// `PaneMessageDialog` — agent panes get "Prompt agent" + prompt
/// copy; plain panes get "Send text". The Web `Textarea` maps to the
/// input port (`rows`/resize are recorded diffs).
pub fn render_message(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let Some(pane) = obj_prop(props, "pane") else {
        return;
    };
    let agent = str_prop(pane, "agent").unwrap_or("");
    let is_agent = !agent.is_empty();
    let pane_id = str_prop(pane, "pane_id").unwrap_or_default();
    let (title, desc, placeholder, action) = if is_agent {
        (
            "Prompt agent".to_string(),
            format!("Submitted through agent.prompt to {agent} in {pane_id}."),
            "Prompt for the agent…".to_string(),
            "Send prompt".to_string(),
        )
    } else {
        (
            "Send text".to_string(),
            format!("Typed into {pane_id} through pane.send_text + enter."),
            "Text to type into the pane…".to_string(),
            "Send".to_string(),
        )
    };
    render_frame(
        ui,
        cx,
        &title,
        &desc,
        vec![input_node("", Some(&placeholder))],
        vec![ghost_button("Cancel"), action_button(&action, None)],
    );
}

/// `PaneDetailsDialog` — `pane` prop drives the diagnostic field
/// rows. The Process / Agent state sections render the harness
/// fallback the Web leg shows without a bridge: "process info
/// unavailable: bridge not connected" and (for agent panes)
/// "no explanation available".
pub fn render_details(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let Some(pane) = obj_prop(props, "pane") else {
        return;
    };
    let get = |k: &str| str_prop(pane, k).unwrap_or("");
    let status = get("agent_status");
    let title = if matches!(status, "working" | "blocked" | "done" | "idle") {
        format!(
            "{} pane details",
            match status {
                "working" => "Working",
                "blocked" => "Blocked",
                "done" => "Done",
                _ => "Idle",
            }
        )
    } else {
        "Pane details".to_string()
    };
    let desc = format!(
        "Internal identifiers and diagnostics for {}.",
        get("pane_id")
    );

    let mut fields: Vec<(String, String)> = vec![
        ("workspace".into(), get("workspace_id").into()),
        ("tab".into(), get("tab_id").into()),
        ("pane".into(), get("pane_id").into()),
        ("terminal".into(), get("terminal_id").into()),
        ("title".into(), {
            let t = get("terminal_title_stripped");
            if !t.is_empty() {
                t.into()
            } else {
                let t2 = get("terminal_title");
                if !t2.is_empty() {
                    t2.into()
                } else {
                    get("title").into()
                }
            }
        }),
        ("label".into(), get("label").into()),
        ("agent".into(), get("agent").into()),
        ("cwd".into(), get("cwd").into()),
        ("foreground cwd".into(), get("foreground_cwd").into()),
    ];
    if let Some(sess) = obj_prop(pane, "agent_session") {
        let a = str_prop(sess, "agent").unwrap_or("");
        let v = str_prop(sess, "value").unwrap_or("");
        if !a.is_empty() || !v.is_empty() {
            fields.push(("agent session".into(), format!("{a} {v}")));
        }
    }
    if let Some(scroll) = obj_prop(pane, "scroll") {
        if let Some(off) = scroll.get("offset_from_bottom").and_then(Value::as_i64) {
            fields.push(("scroll".into(), format!("{off} rows above bottom")));
        }
    }
    let mut rows: Vec<Node> = fields
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(label, value)| layout("row", "md", vec![txt(&label), txt(&value)]))
        .collect();
    // Static harness fallback for the bridge-fetched sections — the
    // Web leg renders the same strings when no bridge is connected.
    rows.push(txt("PROCESS"));
    rows.push(txt("process info unavailable: bridge not connected"));
    if !get("agent").is_empty() {
        rows.push(txt("AGENT STATE"));
        rows.push(txt("no explanation available"));
    }
    render_frame(
        ui,
        cx,
        &title,
        &desc,
        vec![layout("column", "sm", rows)],
        vec![ghost_button("Close")],
    );
}

/// `PaneCopyDialog` — frame + the static custom-range section.
/// Candidate rows/preview need fetched scrollback; the Web leg's
/// deterministic no-bridge state shows the transcript-unavailable
/// notes instead of "loading candidates…" — mirrored here.
pub fn render_copy(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let pane_id = obj_prop(props, "pane")
        .and_then(|p| str_prop(p, "pane_id"))
        .unwrap_or("");
    let body = vec![
        layout(
            "column",
            "sm",
            vec![
                txt("terminal surface not mounted"),
                txt("transcript unavailable: bridge not connected"),
            ],
        ),
        layout(
            "column",
            "md",
            vec![
                layout(
                    "row",
                    "md",
                    vec![
                        txt("Custom range patterns (regex, matched against kept scrollback)"),
                        layout(
                            "row",
                            "sm",
                            vec![
                                txt("clean copy"),
                                comp(
                                    SWITCH,
                                    "Switch",
                                    jprops(&[
                                        ("size", json!("sm")),
                                        ("ariaLabel", json!("Strip display chrome")),
                                        ("checked", json!(false)),
                                    ]),
                                    vec![],
                                ),
                            ],
                        ),
                    ],
                ),
                layout(
                    "grid-cols-2",
                    "sm",
                    vec![
                        input_node_aria(
                            "",
                            Some("start pattern, e.g. ^## Report"),
                            Some("Copy range start pattern"),
                            Some("sm"),
                        ),
                        input_node_aria(
                            "",
                            Some(r"end pattern, e.g. ^Done\."),
                            Some("Copy range end pattern"),
                            Some("sm"),
                        ),
                    ],
                ),
            ],
        ),
    ];
    render_frame_sized(
        ui,
        cx,
        "Copy pane output",
        &format!(
            "Pick a range candidate for {pane_id} — the preview is exactly what gets copied. Estimates mark boundaries inferred from display text."
        ),
        body,
        vec![ghost_button("Close"), action_button("Copy", None)],
        Some("max-w-2xl"),
    );
}

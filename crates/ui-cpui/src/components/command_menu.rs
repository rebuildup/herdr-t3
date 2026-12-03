//! CPUI port of the command-palette story fixture (issue #939,
//! capability `ui.command-palette`).
//!
//! `CommandMenuFixture` (`src/shell/CommandMenu.tsx`) renders the real
//! palette chrome — `CommandDialogPopup` + `CommandInput` +
//! `GROUP_ORDER`-agnostic prop-driven `CommandGroup`/`CommandItem`
//! rows + conditional footer Kbd hints — bypassing bridge state,
//! query filtering (`label`/`keywords` includes-match) and action
//! dispatch. The port synthesizes the same element tree and delegates
//! to the shared `command`/`menu`/`kbd` renders, mirroring
//! `goto_picker.rs`.
//!
//! Fixture-internal nodes:
//!
//! - `PaletteItemBody` — lucide icon + `flex-1 truncate` label +
//!   optional drill-in `ChevronRight` (`size-3.5 muted/60`) +
//!   `CommandShortcut` hint. `children` are text nodes replicating
//!   the Web `textContent` order (label, shortcut) so the parent
//!   option's accessible label matches; rendering reads `props`.
//! - `PaletteGlyph`/`PaletteFooterHint` — alias the goto-picker
//!   glyph/hint renders (same lucide-class approximation bucket).
//!
//! Recorded approximations: lucide→`IconName` glyph mapping
//! (e.g. `Columns2`→`Compare`, `Gauge`→`Zap`, `Bot`→`Cpu`,
//! `Plug`→`Usb`), footer `gap-x-3`→8px rung, footer Kbd
//! color/font overrides→default Kbd metrics, label truncation not
//! expressible, `ms-auto` shortcut→right-aligned cluster.

use cpui::{IconName, Rect, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

use super::goto_picker;
use super::overlay::{self, prop_str};

const COMMAND: &str = "src/components/ui/command.tsx";
const KBD: &str = "src/components/ui/kbd.tsx";
const MENU: &str = "src/shell/CommandMenu.tsx";

const SEARCH_PLACEHOLDER: &str = "Type a command or search workspaces…";

fn comp(name_path: &str, name: &str, props: Option<Value>, children: Vec<Node>) -> Node {
    Node::Component {
        component: format!("{name_path}#{name}"),
        props,
        children,
    }
}

fn text(s: &str) -> Node {
    Node::Text {
        text: s.to_string(),
    }
}

/// lucide fixture icon key → `IconName` approximation.
fn icon_name(key: &str) -> IconName {
    match key {
        "square-pen" => IconName::Edit,
        "panel-left" => IconName::Sidebar,
        "settings" => IconName::Settings,
        "square-terminal" => IconName::Terminal,
        "folder-git" => IconName::FileGit,
        "folder-kanban" => IconName::Table,
        "square-play" => IconName::PlaySquare,
        "history" => IconName::History,
        "git-branch" => IconName::GitBranch,
        "calendar-clock" => IconName::Calendar,
        "messages-square" => IconName::MessageSquare,
        "gauge" => IconName::Zap,
        "package" => IconName::Package,
        "arrow-left-right" => IconName::ArrowLeftRight,
        "bot" => IconName::Cpu,
        "sparkles" => IconName::Sparkle,
        "key-round" => IconName::Key,
        "server" => IconName::Server,
        "plug" => IconName::Usb,
        "square-plus" => IconName::PlusCircle,
        "columns2" => IconName::Compare,
        "maximize-2" => IconName::WindowMaximize,
        "chevron-left" => IconName::ChevronLeft,
        "chevron-right" => IconName::ChevronRight,
        "chevron-up" => IconName::ChevronUp,
        "chevron-down" => IconName::ChevronDown,
        "arrow-left" => IconName::ArrowLeft,
        "arrow-right" => IconName::ArrowRight,
        "arrow-up" => IconName::ArrowUp,
        "arrow-down" => IconName::ArrowDown,
        "monitor" => IconName::Monitor,
        "moon" => IconName::Moon,
        "sun" => IconName::Sun,
        _ => IconName::Sparkle,
    }
}

/// `CommandItem` node — option label = body text concat (label +
/// shortcut, matching Web `textContent`; drill-in chevron is svg).
fn item_node(item: &Value) -> Node {
    let label = item.get("label").and_then(Value::as_str).unwrap_or("");
    let shortcut = item.get("shortcut").and_then(Value::as_str).unwrap_or("");
    comp(
        COMMAND,
        "CommandItem",
        Some(json!({ "value": item.get("id").and_then(Value::as_str).unwrap_or("") })),
        vec![comp(
            MENU,
            "PaletteItemBody",
            Some(item.clone()),
            vec![text(label), text(shortcut)],
        )],
    )
}

fn kbd_text(label: &str) -> Node {
    comp(
        KBD,
        "Kbd",
        Some(json!({ "variant": "outline" })),
        vec![text(label)],
    )
}

fn kbd_glyph(icon: &str) -> Node {
    comp(
        MENU,
        "PaletteGlyph",
        Some(json!({ "icon": icon, "size": 12.0 })),
        vec![],
    )
}

fn footer_hint(label: &str) -> Node {
    comp(
        MENU,
        "PaletteFooterHint",
        Some(json!({ "text": label })),
        vec![],
    )
}

fn kbd_group(kbds: Vec<Node>, label: &str) -> Node {
    let mut children = kbds;
    children.push(footer_hint(label));
    comp(KBD, "KbdGroup", None, children)
}

/// `CommandFooter` — selection hints (Navigate/Select) render only
/// when the result list is non-empty; Esc Close always shows.
fn footer_node(has_groups: bool) -> Node {
    let mut groups = Vec::new();
    if has_groups {
        groups.push(kbd_group(
            vec![kbd_glyph("arrow-up"), kbd_glyph("arrow-down")],
            "Navigate",
        ));
        groups.push(kbd_group(vec![kbd_text("Enter")], "Select"));
    }
    groups.push(kbd_group(vec![kbd_text("Esc")], "Close"));
    comp(
        COMMAND,
        "CommandFooter",
        None,
        vec![Node::Layout {
            layout: "row".to_string(),
            gap: Some("sm".to_string()), // gap-x-3=12px → closest rung
            align: None,
            fill: false,
            children: groups,
        }],
    )
}

fn group_node(group: &Value) -> Node {
    let name = group.get("name").and_then(Value::as_str).unwrap_or("");
    let mut children = vec![comp(COMMAND, "CommandGroupLabel", None, vec![text(name)])];
    if let Some(items) = group.get("items").and_then(Value::as_array) {
        children.extend(items.iter().map(item_node));
    }
    comp(COMMAND, "CommandGroup", None, children)
}

/// `CommandList` body — `role="listbox"` column `p-2`, groups
/// separated by the `[[role=group]+&]:mt-1.5` 6px gap, and the
/// `No results found.` paragraph when the filter is empty.
fn render_list_body(ui: &mut Ui<'_>, props: &Value, cx: &mut MountCx) {
    let t = cx.tokens;
    let groups: Vec<Value> = props
        .get("groups")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let list_children: Vec<Node> = if groups.is_empty() {
        vec![text("No results found.")]
    } else {
        groups.iter().map(group_node).collect()
    };
    let list_label = overlay::label_of(&list_children);
    overlay::surface(
        ui,
        cpui::accesskit::Role::ListBox,
        &list_label,
        true,
        false,
        |ui| {
            ui.column().w_fill().p(8.0).children(|ui| {
                if groups.is_empty() {
                    ui.column()
                        .w_fill()
                        .px(12.0)
                        .py(24.0)
                        .items_center()
                        .children(|ui| {
                            overlay::text(ui, "No results found.", 12.0, t.muted_foreground);
                        });
                    return;
                }
                for (i, group) in groups.iter().enumerate() {
                    if i > 0 {
                        ui.column().h(6.0); // `[[role=group]+&]:mt-1.5`
                    }
                    render_node(ui, &group_node(group), cx, false);
                }
            });
        },
    );
}

/// `CommandMenuFixture` — popup + input + list + footer composed
/// from props, mirroring the Web fixture's element tree.
pub fn render_fixture(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let popup = comp(
        COMMAND,
        "CommandDialogPopup",
        Some(json!({ "ariaLabel": "Command palette" })),
        vec![comp(MENU, "PaletteBody", Some(props.clone()), vec![])],
    );
    render_node(ui, &popup, cx, true);
}

/// Body inside `CommandDialogPopup`: `CommandInput` + listbox +
/// `CommandFooter` (the `Command`/`CommandPanel`/`div.relative`
/// wrappers are structural-only on the Web leg).
pub fn render_body(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let has_groups = props
        .get("groups")
        .and_then(Value::as_array)
        .map(|g| !g.is_empty())
        .unwrap_or(false);
    ui.column().w_fill().children(|ui| {
        render_node(
            ui,
            &comp(
                COMMAND,
                "CommandInput",
                Some(json!({ "placeholder": SEARCH_PLACEHOLDER })),
                vec![],
            ),
            cx,
            false,
        );
        render_list_body(ui, props, cx);
        render_node(ui, &footer_node(has_groups), cx, false);
    });
}

/// `PaletteItemBody` — lucide icon + `flex-1` label + optional
/// drill-in chevron + `CommandShortcut` hint. `props` is the fixture
/// item; `children` are text nodes kept only for the parent option's
/// accessible label (label + shortcut concat).
pub fn render_item_body(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let label = prop_str(props, "label").unwrap_or("");
    let shortcut = prop_str(props, "shortcut").unwrap_or("");
    let drill_in = props
        .get("drillIn")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let icon_key = prop_str(props, "icon").unwrap_or("");
    let has_icon = !icon_key.is_empty();
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(cx.component_index);

    ui.row().w_fill().items_center().gap(8.0).children(|ui| {
        if has_icon {
            let name = icon_name(icon_key);
            let color = t.muted_foreground;
            cx.assets_icon += 1;
            ui.canvas(16.0, 16.0).paint(move |p| {
                if !suppressed {
                    p.icon(name, Rect::new(1.0, 1.0, 14.0, 14.0), color);
                }
            });
        }
        // `min-w-0 flex-1 truncate` label — `w_fill` absorbs the row's
        // free space so the trailing cluster lands at the right edge.
        // `min-h-5` keeps the `text-sm` 20px line box so the option
        // row lands on the Web `py-1.5` + 20px = 32px height.
        ui.column().w_fill().min_w(0.0).min_h(20.0).children(|ui| {
            overlay::text(ui, label, 14.0, t.foreground);
        });
        if drill_in {
            // `ChevronRightIcon size-3.5 text-muted-foreground/60`.
            let color = t.muted_foreground.alpha(0.6);
            cx.assets_icon += 1;
            ui.canvas(14.0, 14.0).paint(move |p| {
                if !suppressed {
                    p.icon(
                        IconName::ChevronRight,
                        Rect::new(1.0, 1.0, 12.0, 12.0),
                        color,
                    );
                }
            });
        }
        if !shortcut.is_empty() {
            // `CommandShortcut` ≈ `render_shortcut`: `ms-auto
            // font-medium text-secondary-label text-xs tracking-widest`
            // (medium/tracking approximated away, ledgered).
            let color = t.muted_foreground;
            overlay::text(ui, shortcut, 12.0, color);
        }
    });
}

/// `PaletteGlyph` — delegates to the goto-picker glyph render
/// (lucide-class `IconName` approximation, `assets_icon` bucket).
pub fn render_glyph(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    goto_picker::render_glyph(ui, props, children, cx);
}

/// `PaletteFooterHint` — delegates to the goto-picker footer-hint
/// render (`font-medium text-sm text-muted-foreground`).
pub fn render_footer_hint(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    goto_picker::render_footer_hint(ui, props, children, cx);
}

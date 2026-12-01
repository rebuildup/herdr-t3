//! CPUI port of `src/shell/CommandMenu.tsx` (issue #939) — empty-store
//! slice.
//!
//! The story mount cannot seed bridge/route/sidebar stores, so
//! `useRouteWorkspace` yields no workspace and `machineListOf` is
//! empty: the palette renders only the four static `Actions` entries
//! plus the three `Appearance` entries, with the full footer hints.
//! Workspace-scoped actions (panel surfaces, tab/pane ops, reorder
//! moves), the `Workspaces`/`Machines` groups, query filtering and all
//! `run` callbacks are a recorded diff pending store fixtures (#940).
//!
//! Chrome reuses the `CommandDialogPopup` metrics; item rows mirror
//! `menu.rs`'s option metrics (`min-h-7 px-2 py-1.5 gap-2`) with the
//! icon/label/chevron/shortcut children emitted directly because
//! lucide glyphs have no manifest component.

use cpui::accesskit::Role;
use cpui::{IconName, Place, Rect, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;

use super::command;
use super::overlay::{hidden, surface, text};

const PLACEHOLDER: &str = "Type a command or search workspaces…";

struct PaletteItem {
    label: &'static str,
    /// Text appended to the option's content-derived label (the
    /// `CommandShortcut` kbd text).
    shortcut: Option<&'static str>,
    icon: IconName,
    /// `drillIn` — trailing `ChevronRight size-3.5`.
    drill_in: bool,
}

const ACTIONS: &[PaletteItem] = &[
    PaletteItem {
        label: "New workspace",
        shortcut: None,
        icon: IconName::PenTool,
        drill_in: false,
    },
    PaletteItem {
        label: "Toggle sidebar",
        // `isMacPlatform() ? "⌘B" : undefined` — the story runner is
        // macOS-only today; the Windows leg is a recorded diff.
        shortcut: Some("⌘B"),
        icon: IconName::Sidebar,
        drill_in: false,
    },
    PaletteItem {
        label: "Open settings",
        shortcut: None,
        icon: IconName::Settings,
        drill_in: false,
    },
    PaletteItem {
        label: "Go to workspace, tab or pane…",
        shortcut: None,
        icon: IconName::Terminal,
        drill_in: true,
    },
];

const APPEARANCE: &[PaletteItem] = &[
    PaletteItem {
        label: "Appearance: Dark",
        shortcut: None,
        icon: IconName::Moon,
        drill_in: false,
    },
    PaletteItem {
        label: "Appearance: Light",
        shortcut: None,
        icon: IconName::Sun,
        drill_in: false,
    },
    PaletteItem {
        label: "Appearance: System",
        shortcut: None,
        icon: IconName::Sun,
        drill_in: false,
    },
];

/// `CommandMenu` — renders only when `open`; emits the empty-store
/// palette (Actions + Appearance groups, no Workspaces/Machines).
/// The closed `<GotoDialog>` sibling renders nothing on both legs.
pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let open = props.get("open").and_then(Value::as_bool).unwrap_or(false);
    if !open {
        return;
    }
    let t = cx.tokens;
    ui.overlay(Place::Fill).children(|ui| {
        ui.stack().w_fill().h_fill().children(|ui| {
            let alpha = if cx.dark { 0.64 } else { 0.60 };
            ui.column().w_fill().h_fill().bg(t.background.alpha(alpha));
            ui.column()
                .w_fill()
                .h_fill()
                .items_center()
                .pt(90.0)
                .children(|ui| {
                    surface(ui, Role::Dialog, "Command palette", false, false, |ui| {
                        ui.column()
                            .w(576.0)
                            .max_h(420.0)
                            .rounded(16.0)
                            .border(1.0, t.border)
                            .bg(t.popover)
                            .children(|ui| {
                                ui.stack().w_fill().children(|ui| {
                                    ui.column().w_fill().children(|ui| {
                                        let input_props =
                                            serde_json::json!({ "placeholder": PLACEHOLDER });
                                        command::render_input(ui, &input_props, &[], cx);
                                        list_body(ui, cx);
                                        footer(ui, cx);
                                    });
                                    hidden(ui, Role::TextInput, "");
                                });
                            });
                    });
                });
        });
    });
}

/// `CommandPanel > CommandList` — `role="listbox"` (`not-empty:p-2`)
/// holding the `Actions` and `Appearance` `CommandGroup`s. The
/// content-derived listbox label is the concatenated item text
/// (truncated at 120 chars like the Web `labelOf`).
fn list_body(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let list_label = listbox_label();
    surface(ui, Role::ListBox, &list_label, true, false, |ui| {
        ui.column().w_fill().p(8.0).children(|ui| {
            group(ui, cx, "Actions", ACTIONS);
            // `[[role=group]+&]:mt-1.5` — 6px gap between sibling
            // groups (outside the group surface, like CSS margin).
            ui.column().h(6.0);
            group(ui, cx, "Appearance", APPEARANCE);
        });
    });
}

fn listbox_label() -> String {
    // The listbox's textContent includes each `CommandGroupLabel`, so
    // group names interleave with their items (Web `labelOf` caps at
    // 120 chars).
    let mut s = String::new();
    for (name, items) in [("Actions", ACTIONS), ("Appearance", APPEARANCE)] {
        s.push_str(name);
        for item in items {
            s.push_str(item.label);
            if let Some(sc) = item.shortcut {
                s.push_str(sc);
            }
        }
    }
    s.chars().take(120).collect()
}

/// `CommandGroup` — `role="group"` labelled by `CommandGroupLabel`,
/// label row `px-2 py-1.5 text-xs text-muted-foreground`.
fn group(ui: &mut Ui<'_>, cx: &mut MountCx, name: &str, items: &[PaletteItem]) {
    surface(ui, Role::Group, name, true, false, |ui| {
        ui.column().w_fill().children(|ui| {
            ui.column().w_fill().px(8.0).py(6.0).children(|ui| {
                // GROUP_LABEL_CLASS_NAME — `font-medium text-xs
                // text-muted-foreground`; the 16px line box matches
                // Tailwind `text-xs` (12/16) → 28px label row.
                ui.row().h(16.0).items_center().children(|ui| {
                    drop(
                        ui.text(name.to_string())
                            .text_size(12.0)
                            .text_color(cx.tokens.muted_foreground)
                            .font_medium(),
                    );
                });
            });
            for item in items {
                palette_item(ui, cx, item);
            }
        });
    });
}

/// `CommandItem` — `role="option"` row: 16px muted icon, truncating
/// label, optional `ChevronRight size-3.5` drill-in affordance and
/// `CommandShortcut` (`ms-auto text-xs` secondary-label kbd text).
fn palette_item(ui: &mut Ui<'_>, cx: &mut MountCx, item: &PaletteItem) {
    let t = cx.tokens;
    let mut label = item.label.to_string();
    if let Some(sc) = item.shortcut {
        label.push_str(sc);
    }
    surface(ui, Role::ListBoxOption, &label, true, false, |ui| {
        ui.row()
            .min_h(28.0)
            .w_fill()
            .px(8.0)
            .py(6.0)
            .gap(8.0)
            .rounded(4.0)
            .items_center()
            .children(|ui| {
                icon(ui, cx, item.icon, 16.0, t.muted_foreground);
                // `min-w-0 flex-1 truncate` label — w_fill pushes the
                // trailing affordances to the row end. The fixed 20px
                // line box matches Tailwind `text-sm` (14/20) so the
                // option lands on the Web's 32px row height.
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .h(20.0)
                    .items_center()
                    .children(|ui| {
                        text(ui, item.label, 14.0, t.foreground);
                    });
                if item.drill_in {
                    icon(
                        ui,
                        cx,
                        IconName::ChevronRight,
                        14.0,
                        t.muted_foreground.alpha(0.6),
                    );
                }
                if let Some(sc) = item.shortcut {
                    // CommandShortcut — `font-medium text-xs
                    // text-secondary-label` (≈ muted-foreground).
                    drop(
                        ui.text(sc.to_string())
                            .text_size(12.0)
                            .text_color(t.muted_foreground)
                            .font_medium(),
                    );
                }
            });
    });
}

/// `CommandFooter` — same chrome as `goto_dialog.rs`; kbds use
/// `variant="outline"` (border key cap) per CommandMenu's JSX.
fn footer(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    ui.column().w_fill().children(|ui| {
        ui.column().w_fill().h(1.0).bg(t.border);
        ui.row()
            .w_fill()
            .bg(t.foreground.alpha(0.025))
            .px(16.0)
            .py(10.0)
            .gap(8.0)
            .items_center()
            .children(|ui| {
                kbd_group(ui, |ui| {
                    arrow_kbd(ui, cx, IconName::ArrowUp);
                    arrow_kbd(ui, cx, IconName::ArrowDown);
                    group_label(ui, cx, "Navigate");
                });
                kbd_group(ui, |ui| {
                    text_kbd(ui, cx, "Enter");
                    group_label(ui, cx, "Select");
                });
                kbd_group(ui, |ui| {
                    text_kbd(ui, cx, "Esc");
                    group_label(ui, cx, "Close");
                });
            });
    });
}

/// `KbdGroup` — `inline-flex items-center gap-1`.
fn kbd_group(ui: &mut Ui<'_>, f: impl FnOnce(&mut Ui<'_>)) {
    ui.row().gap(4.0).items_center().children(f);
}

fn group_label(ui: &mut Ui<'_>, cx: &mut MountCx, s: &str) {
    text(ui, s, 14.0, cx.tokens.muted_foreground);
}

/// `<Kbd variant="outline">` chrome — `h-5 min-w-5 rounded border
/// border-b-2 border-foreground/15 px-1.5`, 12px medium muted content.
/// The Web bottom edge is 2px; CPUI borders are uniform so a 1px
/// border is the recorded approximation.
fn kbd_box(ui: &mut Ui<'_>, cx: &mut MountCx, f: impl FnOnce(&mut Ui<'_>)) {
    ui.row()
        .h(20.0)
        .min_w(20.0)
        .px(6.0)
        .gap(4.0)
        .rounded(4.0)
        .items_center()
        .justify_center()
        .border(1.0, cx.tokens.foreground.alpha(0.15))
        .children(f);
}

fn arrow_kbd(ui: &mut Ui<'_>, cx: &mut MountCx, icon: IconName) {
    let color = cx.tokens.muted_foreground;
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    kbd_box(ui, cx, |ui| {
        ui.canvas(12.0, 12.0).paint(move |p| {
            if suppressed {
                return;
            }
            p.icon(icon, Rect::new(0.0, 0.0, 12.0, 12.0), color);
        });
    });
}

fn text_kbd(ui: &mut Ui<'_>, cx: &mut MountCx, s: &str) {
    let color = cx.tokens.muted_foreground;
    kbd_box(ui, cx, |ui| {
        drop(
            ui.text(s.to_string())
                .text_size(12.0)
                .text_color(color)
                .font_medium(),
        );
    });
}

/// Lucide `size-N` icon on a `N×N` canvas, 1px inset like the other
/// ports' 16px glyphs.
fn icon(ui: &mut Ui<'_>, cx: &mut MountCx, name: IconName, size: f32, color: cpui::Color) {
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    let inset = if size >= 16.0 { 1.0 } else { 0.0 };
    ui.canvas(size, size).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(
            name,
            Rect::new(inset, inset, size - inset * 2.0, size - inset * 2.0),
            color,
        );
    });
}

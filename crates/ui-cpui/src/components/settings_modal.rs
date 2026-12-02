//! CPUI port of `src/shell/SettingsModal.tsx` (issue #939) —
//! general-section slice.
//!
//! The static mount cannot seed the settings stores or the router, so
//! the modal renders its default state: `section = "general"`,
//! `query = ""`, `loginItem = null` ("Available in the desktop app."),
//! `confirmCloseWorkspace = false`, `notifications.position =
//! "top-right"` → "Top right", `settingsChanged = false` (restore
//! defaults disabled). Other sections, settings search, machine
//! dialog and all mutations are recorded diffs pending #940 fixtures.
//!
//! Chrome mirrors the Web DOM: `DialogBackdrop` + centered viewport
//! (`sm:p-6 lg:p-10` → 40px at the 1440px story viewport), popup
//! `max-w-[72rem] max-h-[60rem] rounded-2xl border bg-background`,
//! `w-60` sidebar nav (`bg-sidebar border-r`), `h-12` header with the
//! settings breadcrumb, and the `max-w-4xl` section body.

use cpui::accesskit::Role;
use cpui::{IconName, Place, Rect, Sizing, Ui};
use serde_json::{json, Value};

use crate::manifest::Node;
use crate::mount::MountCx;

use super::overlay::{hidden, surface};
use super::switch;

/// `SECTIONS` — id/label/icon triples; `general` is the active route.
const SECTIONS: &[(&str, IconName)] = &[
    ("General", IconName::Settings),
    ("Appearance", IconName::Palette),
    ("Connections", IconName::Server),
    ("Terminal", IconName::Terminal),
    ("Diagnostics", IconName::Wrench),
    ("About", IconName::Info),
];

/// `SettingsModal` — always-open dialog on the Web leg (`open` is
/// hard-coded); the CPUI port renders unconditionally for the same
/// reason.
pub fn render(ui: &mut Ui<'_>, _props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    // `DialogPrimitive.Portal` → body-level overlay, escaping the
    // padded story root exactly like the Web portal.
    ui.overlay(Place::Fill).children(|ui| {
        ui.stack().w_fill().h_fill().children(|ui| {
            // `dialog-backdrop`: background at 60% (dark 64%), blur diff.
            let alpha = if cx.dark { 0.64 } else { 0.60 };
            ui.column().w_fill().h_fill().bg(t.background.alpha(alpha));
            // Viewport `sm:p-6 lg:p-10` → 40px padding at 1440px; the
            // popup is `size-full` capped at 72rem×60rem.
            ui.column()
                .w_fill()
                .h_fill()
                .items_center()
                .justify_center()
                .p(40.0)
                .children(|ui| {
                    surface(ui, Role::Dialog, "Settings", false, true, |ui| {
                        // `sm:shadow-2xl/40` lives on a wrapper: cpui
                        // clips an element's own shadow to its bounds
                        // when `overflow_hidden` is set, while CSS
                        // `overflow:hidden` never clips box-shadow.
                        ui.column()
                            .w(1152.0)
                            .h_fill()
                            .rounded(16.0)
                            .shadow(50.0, 25.0, cpui::Color::hex(0x000000).alpha(0.3))
                            .children(|ui| {
                                ui.column()
                                    .w_fill()
                                    .h_fill()
                                    .rounded(16.0)
                                    .border(1.0, t.border)
                                    .bg(t.background)
                                    .overflow_hidden()
                                    .children(|ui| {
                                        ui.row().h_fill().min_h(0.0).children(|ui| {
                                            nav(ui, cx);
                                            // `border-r` on the nav → 1px hairline.
                                            ui.column().w(1.0).h_fill().bg(t.sidebar_border);
                                            content(ui, cx);
                                        });
                                    });
                            });
                    });
                });
        });
    });
}

/// Left `nav` — search field + the six section buttons. `px-2 pt-2
/// pb-3 gap-1`; the `w-60` box minus its `border-r` is 239px.
fn nav(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    let label = format!(
        "/{}",
        SECTIONS
            .iter()
            .map(|(l, _)| *l)
            .collect::<Vec<_>>()
            .join("")
    );
    surface(ui, Role::Navigation, &label, false, true, |ui| {
        ui.column()
            .w(239.0)
            .h_fill()
            .bg(t.sidebar)
            .px(8.0)
            .pt(8.0)
            .pb(12.0)
            .gap(4.0)
            .children(|ui| {
                // Search row: `h-8 gap-2 rounded-md px-2 py-1.5`.
                ui.row()
                    .w_fill()
                    .h(32.0)
                    .px(8.0)
                    .gap(8.0)
                    .items_center()
                    .rounded(6.0)
                    .children(|ui| {
                        icon(
                            ui,
                            cx,
                            IconName::Search,
                            16.0,
                            t.sidebar_muted_foreground.alpha(0.8),
                        );
                        // `SidebarInput` — flex-1 textbox, "Search" placeholder.
                        ui.canvas(Sizing::FILL, 21.0)
                            .aria_role(Role::TextInput)
                            .aria_label("Search settings".to_string())
                            .paint(move |p| {
                                p.text(cpui::Font::ui(14.0), (0.0, 3.0), "Search", t.placeholder);
                            });
                        // `<Kbd>/</Kbd>` — default variant chrome.
                        ui.row()
                            .h(20.0)
                            .min_w(20.0)
                            .px(4.0)
                            .gap(4.0)
                            .rounded(4.0)
                            .items_center()
                            .justify_center()
                            .bg(t.foreground.alpha(0.07))
                            .children(|ui| {
                                drop(
                                    ui.text("/")
                                        .text_size(12.0)
                                        .text_color(t.muted_foreground)
                                        .font_medium(),
                                );
                            });
                    });
                // `mt-1 flex flex-col gap-1` section list.
                ui.column().w_fill().pt(4.0).gap(4.0).children(|ui| {
                    for (i, (label, icon_name)) in SECTIONS.iter().enumerate() {
                        section_button(ui, cx, i == 0, label, *icon_name);
                    }
                });
            });
    });
}

/// One settings nav `<button>` — `h-8 gap-2 rounded-(--control-radius)
/// py-1.5 ps-2.5 pe-2 text-sm`; active gets `bg-sidebar-row-selected
/// font-medium`, inactive `text-sidebar-muted-foreground/80`.
fn section_button(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    active: bool,
    label: &str,
    icon_name: IconName,
) {
    let t = cx.tokens;
    surface(ui, Role::Button, label, true, false, |ui| {
        let mut row = ui
            .row()
            .w_fill()
            .h(32.0)
            .pl(10.0)
            .pr(8.0)
            .gap(8.0)
            .items_center()
            .rounded(6.0);
        let color = if active {
            row = row.bg(t.sidebar_row_selected);
            t.sidebar_foreground
        } else {
            t.sidebar_muted_foreground.alpha(0.8)
        };
        row.children(|ui| {
            icon(ui, cx, icon_name, 16.0, color);
            let text_el = ui.text(label.to_string()).text_size(14.0).text_color(color);
            if active {
                drop(text_el.font_medium());
            } else {
                drop(text_el);
            }
        });
    });
}

/// Right content column — `h-12` breadcrumb header + scrollable
/// `max-w-4xl` section body.
fn content(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    ui.column().w_fill().min_w(0.0).h_fill().children(|ui| {
        // Header: `h-12 items-center gap-3 border-b ps-5 pe-2`.
        ui.row()
            .w_fill()
            .h(48.0)
            .px(8.0)
            .pl(20.0)
            .gap(12.0)
            .items_center()
            .justify_between()
            .children(|ui| {
                breadcrumb(ui, cx);
                header_actions(ui, cx);
            });
        ui.column().w_fill().h(1.0).bg(t.border);
        // `overflow-y-auto` body → `mx-auto max-w-4xl gap-8 px-6 pt-6 pb-12`.
        ui.column().w_fill().h_fill().items_center().children(|ui| {
            ui.column()
                .w(896.0)
                .pt(24.0)
                .pb(48.0)
                .px(24.0)
                .gap(32.0)
                .children(|ui| {
                    settings_section(ui, cx, "Application", |ui, cx| {
                        settings_row(
                            ui,
                            cx,
                            "Launch at login",
                            "Available in the desktop app.",
                            |ui, cx| {
                                switch::render_switch(
                                    ui,
                                    &json!({
                                        "checked": false,
                                        "disabled": true,
                                        "ariaLabel": "Launch at login",
                                    }),
                                    &[],
                                    cx,
                                );
                            },
                        );
                        hairline(ui, cx);
                        settings_row(
                            ui,
                            cx,
                            "Confirm before closing workspace",
                            "Ask before closing a workspace that still has panes.",
                            |ui, cx| {
                                switch::render_switch(
                                    ui,
                                    &json!({
                                        "checked": false,
                                        "ariaLabel": "Confirm before closing workspace",
                                    }),
                                    &[],
                                    cx,
                                );
                            },
                        );
                    });
                    settings_section(ui, cx, "Notifications", |ui, cx| {
                        settings_row(
                            ui,
                            cx,
                            "Notification position",
                            "Where in-app notices stack. Top positions stay clear of the window titlebar.",
                            |ui, cx| {
                                position_select(ui, cx);
                            },
                        );
                    });
                });
        });
    });
}

/// Breadcrumb `<nav aria-label="Settings breadcrumb">` — `ol` list with
/// `Settings` / `/` / `General` items (`sm:gap-3` → 12px).
fn breadcrumb(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    surface(
        ui,
        Role::Navigation,
        "Settings breadcrumb",
        false,
        false,
        |ui| {
            surface(ui, Role::List, "Settings/General", false, false, |ui| {
                ui.row().h(20.0).gap(12.0).items_center().children(|ui| {
                    crumb_item(ui, "Settings", t.muted_foreground, true);
                    crumb_item(ui, "/", t.icon_muted, false);
                    crumb_item(ui, "General", t.foreground, true);
                });
            });
        },
    );
}

fn crumb_item(ui: &mut Ui<'_>, label: &str, color: cpui::Color, medium: bool) {
    surface(ui, Role::ListItem, label, false, false, |ui| {
        ui.row().h(20.0).items_center().children(|ui| {
            let text_el = ui.text(label.to_string()).text_size(14.0).text_color(color);
            if medium {
                drop(text_el.font_medium());
            } else {
                drop(text_el);
            }
        });
    });
}

/// Header actions — ghost `Restore app defaults` (disabled: defaults
/// unchanged) + icon-sm `Close`. The mobile `sm:hidden` back button is
/// `display:none` on the Web leg; its lucide glyph still counts toward
/// the Asset axis, so an invisible 1px surrogate is painted.
fn header_actions(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    ui.row().gap(4.0).items_center().children(|ui| {
        surface(
            ui,
            Role::Button,
            "Restore app defaults",
            false,
            false,
            |ui| {
                ui.row()
                    .h(24.0)
                    .px(7.0)
                    .gap(4.0)
                    .items_center()
                    .rounded(6.0)
                    .opacity(0.5)
                    .children(|ui| {
                        icon(ui, cx, IconName::RotateCcw, 14.0, t.foreground);
                        // `size="xs"` at sm+ → `text-xs` (12px).
                        drop(
                            ui.text("Restore app defaults")
                                .text_size(12.0)
                                .text_color(t.foreground),
                        );
                    });
            },
        );
        surface(ui, Role::Button, "Close", false, false, |ui| {
            ui.row()
                .w(28.0)
                .h(28.0)
                .items_center()
                .justify_center()
                .rounded(6.0)
                .children(|ui| {
                    icon(ui, cx, IconName::Close, 16.0, t.foreground);
                });
        });
        // `sm:hidden` mobile back button — DOM-present, never painted.
        cx.assets_icon += 1;
        let suppressed = cx.drop_asset && cx.asset_drop_index == Some(cx.component_index);
        ui.overlay(Place::Exact(0.0, 0.0)).children(|ui| {
            ui.canvas(1.0, 1.0).paint(move |p| {
                if !suppressed {
                    p.icon(
                        IconName::ArrowLeft,
                        Rect::new(0.0, 0.0, 1.0, 1.0),
                        t.foreground.alpha(0.0),
                    );
                }
            });
        });
    });
}

/// `SettingsSection` — `flex flex-col gap-2.5` with an `h2` header row
/// (`min-h-7 px-4`) and the rounded group card.
fn settings_section(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    title: &str,
    rows: impl FnOnce(&mut Ui<'_>, &mut MountCx),
) {
    let t = cx.tokens;
    ui.column().w_fill().gap(10.0).children(|ui| {
        ui.row()
            .w_fill()
            .min_h(28.0)
            .px(16.0)
            .items_center()
            .children(|ui| {
                surface(ui, Role::Heading, title, false, false, |ui| {
                    ui.row().h(28.0).items_center().children(|ui| {
                        drop(
                            ui.text(title.to_string())
                                .text_size(16.0)
                                .text_color(t.foreground)
                                .font_semibold(),
                        );
                    });
                });
            });
        ui.column()
            .w_fill()
            .rounded(12.0)
            .border(1.0, t.border.alpha(0.6))
            .bg(t.card.alpha(0.4))
            .children(|ui| rows(ui, cx));
    });
}

/// `SettingsRow` — `flex items-center justify-between gap-4 px-4 py-3`
/// with the label/description column and the control slot.
fn settings_row(
    ui: &mut Ui<'_>,
    cx: &mut MountCx,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut Ui<'_>, &mut MountCx),
) {
    let t = cx.tokens;
    ui.row()
        .w_fill()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .items_center()
        .children(|ui| {
            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                surface(ui, Role::Heading, label, true, false, |ui| {
                    ui.row().h(20.0).items_center().children(|ui| {
                        drop(
                            ui.text(label.to_string())
                                .text_size(14.0)
                                .text_color(t.foreground)
                                .font_medium(),
                        );
                    });
                });
                ui.row().h(18.0).items_start().children(|ui| {
                    drop(
                        ui.text(description.to_string())
                            .text_size(12.0)
                            .line_height(18.0)
                            .text_color(t.muted_foreground),
                    );
                });
            });
            ui.row()
                .gap(8.0)
                .items_center()
                .children(|ui| control(ui, cx));
        });
}

/// `*:not-first:border-t border-border/50` row separator.
fn hairline(ui: &mut Ui<'_>, cx: &mut MountCx) {
    ui.column().w_fill().h(1.0).bg(cx.tokens.border.alpha(0.5));
}

/// Closed `Select` for notification position — `SelectTrigger
/// className="w-36"` shows `POSITION_LABELS["top-right"]` = "Top right".
/// The Web trigger's computed accName is the value text, not the
/// `aria-label`, so the combobox label is "Top right".
fn position_select(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let t = cx.tokens;
    surface(ui, Role::ComboBox, "Top right", false, false, |ui| {
        // Same metrics as `ui/select.rs` `SelectTrigger` (`px-2 py-1
        // text-2xs` + border = 26px border-box, `w-36` = 144px).
        ui.row()
            .w(144.0)
            .h(26.0)
            .px(8.0)
            .gap(6.0)
            .rounded(6.0)
            .border(1.0, t.input)
            .bg(t.background)
            .text_size(11.0)
            .items_center()
            .justify_between()
            .children(|ui| {
                drop(ui.text("Top right").text_color(t.foreground));
                icon(ui, cx, IconName::ChevronDown, 14.0, t.muted_foreground);
            });
    });
    // Base UI renders a visually-hidden input for the closed select.
    ui.overlay(Place::Exact(0.0, 0.0))
        .children(|ui| hidden(ui, Role::TextInput, ""));
}

/// Lucide `size-N` icon on an `N×N` canvas — same convention as the
/// other surface ports (1px inset at ≥16px).
fn icon(ui: &mut Ui<'_>, cx: &mut MountCx, name: IconName, size: f32, color: cpui::Color) {
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    let inset = if size >= 16.0 { 1.0 } else { 0.0 };
    let (iw, ih, idx) = super::overlay::icon_canvas_metrics(cx, size);
    ui.canvas(iw, ih).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(
            name,
            Rect::new(inset + idx, inset, size - inset * 2.0, size - inset * 2.0),
            color,
        );
    });
}

//! CPUI port of `src/components/ui/select.tsx` (issue #931).
//!
//! Spec source: `SelectTrigger` = `flex items-center justify-between
//! gap-1.5 rounded-md border border-input bg-background px-2 py-1
//! text-2xs`, trailing `ChevronDown` `size-3.5` muted;
//! `SelectContent` = `min-w-32 rounded-md border bg-popover p-1
//! shadow-md`; `SelectItem` = `flex items-center gap-1.5 rounded-sm
//! px-2 py-1.5 text-sm` + `Check` indicator when selected.
//! Open state, positioning and item activation are recorded diffs;
//! `selected` maps to the manifest `selected` prop.

use cpui::accesskit::Role;
use cpui::{IconName, Place, Rect, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

pub use super::dialog::render_passthrough;
use super::overlay::{hidden, label_of, prop_bool, surface};

/// `Select` root — Base UI renders a visually-hidden form input;
/// the static mount emits the same 1×1 surrogate at the window origin
/// where the unanchored Web fallback lands.
pub fn render_root(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    ui.overlay(Place::At(0.0, 0.0))
        .children(|ui| hidden(ui, Role::TextInput, ""));
    for child in children {
        render_node(ui, child, cx, false);
    }
}

/// Tailwind width utilities on `SelectTrigger` (`w-44`, `w-40`,
/// `min-w-40 flex-1`) — story surfaces size triggers explicitly; the
/// base trigger is auto-width like the Web `inline-flex`.
/// Returns `(fixed_px, fill, min_w_px)`.
fn trigger_sizing(props: &Value) -> (Option<f32>, bool, Option<f32>) {
    let class = props
        .get("className")
        .or_else(|| props.get("class_name"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let mut min_w = None;
    let mut w = None;
    let mut fill = false;
    for tok in class.split_whitespace() {
        if tok == "flex-1" {
            fill = true;
        } else if let Some(rest) = tok.strip_prefix("min-w-") {
            if let Ok(n) = rest.parse::<f32>() {
                min_w = Some(n * 4.0);
            }
        } else if let Some(rest) = tok.strip_prefix("w-") {
            if let Ok(n) = rest.parse::<f32>() {
                w = Some(n * 4.0);
            }
        }
    }
    (w, fill, min_w)
}

/// `SelectTrigger` — bordered row with value text + chevron glyph;
/// `role="combobox"` labelled by the value text (auto width like the
/// Web `inline-flex` trigger).
pub fn render_trigger(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let disabled = prop_bool(props, "disabled");
    let label = label_of(children);
    let (w, fill, min_w) = trigger_sizing(props);

    // The Web trigger is `inline-flex` — shrink-to-fit even inside the
    // block story root. A plain row wrapper keeps the aria surface at
    // content width; the stretched row itself carries no node. `flex-1`
    // needs the wrapper to claim the row's free space or the inner
    // `w_fill` surface has nothing to grow into.
    let mut wrap = ui.row().items_center();
    if fill {
        wrap = wrap.w_fill();
    }
    wrap.children(|ui| {
        surface(ui, Role::ComboBox, &label, fill, false, |ui| {
            let mut row = ui
                .row()
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .rounded(6.0)
                .border(1.0, t.input)
                .bg(t.background)
                // `text-2xs` = 11px — bare value text must not inherit
                // the 16px story-root base.
                .text_size(11.0)
                .items_center()
                .justify_between();
            if fill {
                row = row.w_fill();
            } else if let Some(px) = w {
                row = row.w(px);
            }
            if let Some(mw) = min_w {
                row = row.min_w(mw);
            }
            if disabled {
                row = row.opacity(0.5);
            }
            row.children(|ui| {
                ui.row().gap(6.0).items_center().children(|ui| {
                    for child in children {
                        if !matches!(child, Node::Text { .. }) {
                            render_node(ui, child, cx, false);
                        }
                    }
                });
                chevron_down(ui, cx);
            });
        });
    });
}

fn chevron_down(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let color = cx.tokens.muted_foreground;
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    ui.canvas(14.0, 14.0).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(
            IconName::ChevronDown,
            Rect::new(1.0, 1.0, 12.0, 12.0),
            color,
        );
    });
}

/// `SelectValue` — truncating value text.
pub fn render_value(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    for child in children {
        render_node(ui, child, cx, false);
    }
}

/// `SelectContent` — `role="listbox"` popup; the unanchored Web
/// fallback parks the positioner at (5,15) for this story layout.
pub fn render_content(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let list_label = label_of(children);
    ui.overlay(Place::At(5.0, 15.0)).children(|ui| {
        surface(ui, Role::ListBox, &list_label, false, false, |ui| {
            ui.column()
                .min_w(128.0)
                .rounded(6.0)
                .border(1.0, t.border)
                .bg(t.popover)
                .children(|ui| {
                    ui.column().p(4.0).w_fill().children(|ui| {
                        for child in children {
                            render_node(ui, child, cx, false);
                        }
                    });
                });
        });
    });
}

/// `SelectItem` — `role="option"` row + `Check` indicator when
/// `selected`.
pub fn render_item(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let _t = cx.tokens;
    let selected = prop_bool(props, "selected");
    let disabled = prop_bool(props, "disabled");
    let label = label_of(children);

    surface(ui, Role::ListBoxOption, &label, true, false, |ui| {
        let mut row = ui
            .row()
            .w_fill()
            .px(8.0)
            .py(6.0)
            .gap(6.0)
            .rounded(4.0)
            .text_size(14.0)
            .items_center();
        if disabled {
            row = row.opacity(0.64);
        }
        row.children(|ui| {
            if selected {
                check_icon(ui, cx);
            }
            for child in children {
                render_node(ui, child, cx, false);
            }
        });
    });
}

fn check_icon(ui: &mut Ui<'_>, cx: &mut MountCx) {
    let color = cx.tokens.muted_foreground;
    cx.assets_icon += 1;
    let index = cx.component_index;
    let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
    ui.canvas(14.0, 14.0).paint(move |p| {
        if suppressed {
            return;
        }
        p.icon(IconName::Check, Rect::new(1.0, 1.0, 12.0, 12.0), color);
    });
}

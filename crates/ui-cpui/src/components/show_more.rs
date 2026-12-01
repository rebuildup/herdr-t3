//! CPUI port of `src/components/ui/show-more-button.tsx`
//! `ShowMoreButton` (issue #935).
//!
//! Spec source: a full-width disclosure row —
//! `flex w-full items-center gap-2.5 rounded-md px-2.5 text-left
//! text-sm text-sidebar-muted-foreground`, hover
//! `bg-sidebar-row-hover` + `text-sidebar-foreground`. Leading
//! `ChevronDown`/`ChevronUp` lucide icon `size-4` (16px); label
//! `Show {remaining} more` / `Show less`. `aria-expanded` is not
//! observable in the evidence vocabulary.
//!
//! The chevron uses cpui's built-in `IconName::ChevronDown/Up`,
//! which shares lucide's exact 24px chevron path. Counts as the
//! component's icon asset for the Asset axis.

use cpui::accesskit::Role;
use cpui::{CursorIcon, IconName, Key, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let remaining = props
        .get("remaining")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let expanded = props
        .get("expanded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let label = if expanded {
        "Show less".to_string()
    } else {
        format!("Show {remaining} more")
    };
    let t = cx.tokens;

    // Asset axis: the chevron is this component's icon asset.
    let paint_icon = !(cx.drop_asset && cx.asset_drop_index == Some(cx.component_index));
    if paint_icon {
        cx.assets_icon += 1;
    }

    ui.stack().w_fill().children(|ui| {
        let mut row = ui
            .row()
            .w_fill()
            .h(20.0)
            .gap(10.0)
            .px(10.0)
            .rounded(6.0)
            .items_center()
            .hover(move |s| s.bg(t.sidebar_row_hover));
        row = row.opacity(1.0);
        let (_, response) = row.children_with_response(|ui| {
            if paint_icon {
                ui.icon(if expanded {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                })
                .size(16.0)
                .text_color(t.sidebar_muted_foreground);
            }
            ui.text(label.clone())
                .text_size(14.0)
                .text_color(t.sidebar_muted_foreground);
        });
        if response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }

        let canvas = ui
            .canvas(cpui::Sizing::FILL, cpui::Sizing::FILL)
            .rounded(6.0)
            .aria_role(Role::Button)
            .aria_label(label.clone())
            .keys(&[Key::Space, Key::Enter])
            .paint(|_| {});
        let activated = canvas.clicked()
            || ui.key_pressed_on(&canvas, Key::Space)
            || ui.key_pressed_on(&canvas, Key::Enter);
        if activated {
            cx.events.push(format!("click:{label}"));
        }
    });
}

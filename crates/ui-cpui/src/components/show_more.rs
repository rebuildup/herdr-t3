//! CPUI port of `src/components/ui/show-more-button.tsx` (issue #935).
//!
//! Spec source: full-width disclosure row — `flex w-full items-center
//! gap-2.5 px-2.5 text-left text-sm text-sidebar-muted-foreground`;
//! leading `ChevronDown`/`ChevronUp` 16px glyph; label "Show N more" /
//! "Show less"; `aria-expanded` on the button. Sidebar tokens have no
//! CPUI counterpart — `muted_foreground` stands in (recorded diff).

use cpui::accesskit::Role;
use cpui::{IconName, Rect, Ui};
use serde_json::Value;

use super::overlay::{prop_bool, prop_f32, surface, text};
use crate::manifest::Node;
use crate::mount::MountCx;

/// `ShowMoreButton` — progressive-disclosure row.
pub fn render_show_more(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let expanded = prop_bool(props, "expanded");
    let remaining = prop_f32(props, "remaining").unwrap_or(0.0) as u32;
    let label = if expanded {
        "Show less".to_string()
    } else {
        format!("Show {remaining} more")
    };
    surface(ui, Role::Button, &label, true, false, |ui| {
        ui.row()
            .w_fill()
            .h(20.0)
            .px(10.0)
            .gap(10.0)
            .rounded(6.0)
            .items_center()
            .children(|ui| {
                cx.assets_icon += 1;
                let index = cx.component_index;
                let suppressed = cx.drop_asset && cx.asset_drop_index == Some(index);
                let icon = if expanded {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                };
                ui.canvas(16.0, 16.0).paint(move |p| {
                    if suppressed {
                        return;
                    }
                    p.icon(icon, Rect::new(1.0, 1.0, 14.0, 14.0), t.muted_foreground);
                });
                text(ui, &label, 14.0, t.muted_foreground);
            });
    });
}

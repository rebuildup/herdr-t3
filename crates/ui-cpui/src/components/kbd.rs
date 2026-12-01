//! CPUI port of `src/components/ui/kbd.tsx` (issue #935).
//!
//! Spec source: `Kbd` = `inline-flex h-5 min-w-5 items-center
//! justify-center gap-1 rounded px-1 font-medium text-muted-foreground
//! text-xs`; `default` variant adds `bg-foreground/[0.07]`, `outline`
//! adds `border border-b-2 border-foreground/15 px-1.5`. `KbdGroup` =
//! `inline-flex items-center gap-1`. No ARIA role on the Web side.

use cpui::Ui;
use serde_json::Value;

use super::overlay::{prop_str, text};
use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

/// `Kbd` — keyboard hint chip.
pub fn render_kbd(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let t = cx.tokens;
    let variant = prop_str(props, "variant").unwrap_or("default");
    let outline = variant == "outline";
    let label = children.iter().map(Node::text_content).collect::<String>();
    let mut el = ui
        .row()
        .h(20.0)
        .min_w(20.0)
        .px(if outline { 6.0 } else { 4.0 })
        .gap(4.0)
        .rounded(4.0)
        .items_center()
        .justify_center();
    if outline {
        el = el.border(1.0, t.foreground.alpha(0.15));
    } else {
        el = el.bg(t.foreground.alpha(0.07));
    }
    el.children(|ui| {
        text(ui, &label, 12.0, t.muted_foreground);
        for child in children {
            if !matches!(child, Node::Text { .. }) {
                render_node(ui, child, cx, false);
            }
        }
    });
}

/// `KbdGroup` — inline row of kbd hints.
pub fn render_kbd_group(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    ui.row().gap(4.0).items_center().children(|ui| {
        for child in children {
            render_node(ui, child, cx, false);
        }
    });
}

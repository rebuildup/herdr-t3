//! CPUI port of `src/components/ui/badge.tsx` + `status-badge.tsx`
//! (issue #935).
//!
//! Spec source: `badgeVariants` cva — `inline-flex items-center
//! justify-center gap-1 rounded-sm border border-transparent
//! font-medium`; sizes resolve at the `sm:` breakpoint (1440px story
//! viewport): default `h-4.5 min-w-4.5 px-3 text-xs`, control
//! `h-6 min-w-6 px-7 text-xs`, lg `h-5.5 min-w-5.5 px-5 text-sm`,
//! sm `h-4 min-w-4 px-3 text-[10px] rounded`. Variants map to the
//! token surfaces; the `label` variant's `color-mix(--label)` has no
//! token — approximated with `muted` (recorded diff). `StatusBadge`
//! is the status→variant indirection, ported verbatim.

use cpui::Ui;
use serde_json::Value;

use super::overlay::prop_str;
use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

/// Resolved badge paint: (bg, fg, border).
fn variant_colors(cx: &MountCx, variant: &str) -> (cpui::Color, cpui::Color, Option<cpui::Color>) {
    let t = cx.tokens;
    let a = if cx.dark { 0.16 } else { 0.08 };
    match variant {
        "destructive" => (t.destructive, t.primary_foreground, None),
        "error" => (t.destructive.alpha(a), t.destructive_foreground, None),
        "info" => (t.info.alpha(a), t.info_foreground, None),
        "outline" => {
            let bg = if cx.dark {
                t.input.alpha(0.32)
            } else {
                t.background
            };
            (bg, t.foreground, Some(t.border))
        }
        "secondary" => (t.secondary, t.secondary_foreground, None),
        "success" => (t.success.alpha(a), t.success_foreground, None),
        "warning" => (t.warning.alpha(a), t.warning_foreground, None),
        "label" => (t.muted, t.muted_foreground, None),
        _ => (t.primary, t.primary_foreground, None),
    }
}

/// `Badge` — non-interactive status chip (span, no ARIA role).
pub fn render_badge(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let variant = prop_str(props, "variant").unwrap_or("default");
    let size = prop_str(props, "size").unwrap_or("default");
    let (h, min_w, px, font, rounded) = match size {
        "control" => (24.0, 24.0, 7.0, 12.0, 4.0),
        "lg" => (22.0, 22.0, 5.0, 14.0, 2.0),
        "sm" => (16.0, 16.0, 3.0, 10.0, 4.0),
        _ => (18.0, 18.0, 3.0, 12.0, 2.0),
    };
    let (bg, fg, border) = variant_colors(cx, variant);
    let mut el = ui
        .row()
        .h(h)
        .min_w(min_w)
        .px(px)
        .gap(4.0)
        .rounded(rounded)
        .items_center()
        .justify_center()
        .bg(bg);
    if let Some(b) = border {
        el = el.border(1.0, b);
    }
    el.children(|ui| {
        for child in children {
            match child {
                Node::Text { text } => {
                    drop(ui.text(text.clone()).text_size(font).text_color(fg));
                }
                _ => render_node(ui, child, cx, false),
            }
        }
    });
}

/// `StatusBadge` — `status` prop maps onto the badge variant table.
pub fn render_status_badge(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let status = prop_str(props, "status").unwrap_or("neutral");
    let variant = match status {
        "ok" => "success",
        "info" => "info",
        "warning" => "warning",
        "error" => "error",
        _ => "outline",
    };
    let mut merged = props.clone();
    merged["variant"] = Value::String(variant.to_string());
    render_badge(ui, &merged, children, cx);
}

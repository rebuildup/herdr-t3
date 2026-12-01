//! CPUI port of `src/components/ui/scroll-area.tsx` `ScrollArea`
//! (issue #935).
//!
//! Spec source: Base UI `ScrollArea.Root`/`Viewport` — root
//! `relative size-full min-h-0 overflow-hidden rounded-[inherit]`,
//! viewport `h-full overflow-auto overscroll-contain`. Scrollbars are
//! `opacity-0` until hover/scroll (`data-hovering`/`data-scrolling`),
//! so they are invisible in the initial-frame evidence on both legs;
//! cpui's `ui.scroll()` draws its own scrollbar only while hovered,
//! dragged or swiped — equivalent observable behavior.
//!
//! `scrollFade`/`scrollbarGutter`/`hideScrollbars`/`chainVerticalScroll`
//! have no manifest-observable effect at initial frame and are
//! accepted-but-ignored (ledgered). `className` is parsed only for
//! `h-*`/`w-*`/`max-h-*`/`size-*` Tailwind spacing utilities so stories
//! can bound the viewport (`h-64` → 256px); arbitrary classes are a
//! known gap, same class as skeleton's `className` sizing.

use cpui::Ui;
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

/// Parse `h-<n>`/`w-<n>`/`max-h-<n>`/`size-<n>` from a `className`
/// string. Tailwind spacing: `n` (integer or `.5` steps) × 4px;
/// `px`→1, `full`→fill handled by caller.
fn class_len(class_name: &str, prefix: &str) -> Option<f32> {
    for cls in class_name.split_whitespace() {
        let Some(rest) = cls.strip_prefix(prefix) else {
            continue;
        };
        // Avoid matching e.g. `h-` inside `max-h-` for prefix "h-":
        // require the char before the match boundary — strip_prefix on
        // the whole token already guarantees the token starts with it.
        return match rest {
            "px" => Some(1.0),
            "auto" | "full" | "screen" | "dvh" | "svh" | "lvh" | "min" | "max" | "fit"
            | "none" => None,
            _ => rest.parse::<f32>().ok().map(|n| n * 4.0),
        };
    }
    None
}

fn sizing_from_class(class_name: &str) -> (Option<f32>, Option<f32>, Option<f32>) {
    // (height, width, max_height)
    (
        class_len(class_name, "h-"),
        class_len(class_name, "w-"),
        class_len(class_name, "max-h-"),
    )
}

pub fn render(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let class_name = props
        .get("className")
        .and_then(Value::as_str)
        .unwrap_or("");
    let (h, w, max_h) = sizing_from_class(class_name);

    let mut scroll = ui.scroll();
    // Web root is `size-full`: full width of the parent always; height
    // is content-driven unless className bounds it.
    scroll = scroll.w_fill();
    if let Some(h) = h {
        scroll = scroll.h(h);
    }
    if let Some(w) = w {
        scroll = scroll.w(w);
    }
    if let Some(max_h) = max_h {
        scroll = scroll.max_h(max_h);
    }
    scroll.children(|ui| {
        for child in children {
            render_node(ui, child, cx, false);
        }
    });
}

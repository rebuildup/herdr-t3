//! CPUI port of `src/components/ui/separator.tsx` (issue #935).
//!
//! Spec source: `Separator` = `shrink-0 bg-border`; horizontal
//! `h-px w-full`, vertical `w-px self-stretch`. `role="separator"` is
//! outside the evaluator's SEMANTIC_ROLES set, so no AccessKit node is
//! emitted — the hairline div is the whole port.

use cpui::Ui;
use serde_json::Value;

use super::overlay::prop_str;
use crate::mount::MountCx;

/// `Separator` — 1px rule.
pub fn render_separator(
    ui: &mut Ui<'_>,
    props: &Value,
    _children: &[crate::manifest::Node],
    cx: &mut MountCx,
) {
    let color = cx.tokens.border;
    if prop_str(props, "orientation").unwrap_or("horizontal") == "vertical" {
        ui.column().w(1.0).h_fill().bg(color);
    } else {
        ui.column().w_fill().h(1.0).bg(color);
    }
}

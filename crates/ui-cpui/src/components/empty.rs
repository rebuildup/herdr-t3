//! CPUI port of `src/components/ui/empty.tsx` (issue #935).
//!
//! Spec source: `empty.tsx` — `Empty` is a centered column
//! (`flex min-w-0 flex-1 flex-col items-center justify-center
//! text-center`) with size rungs compact/default/hero; `EmptyHeader`
//! `max-w-sm` centered column; `EmptyTitle` `font-semibold text-xl`
//! (hero: `text-2xl sm:text-3xl`, compact: 17px); `EmptyDescription`
//! `text-sm text-muted-foreground` (compact: 13px);
//! `EmptyContent` `max-w-sm gap-4 text-sm` column; `EmptyMedia`
//! `relative mb-6` with the `icon` variant's decorative offset
//! backing tiles.
//!
//! All parts are plain `div`s on the Web leg — no ARIA roles — so
//! Structure/Geometry are UNVERIFIED by design; Pixel/Semantic carry
//! the comparison (same class as badge/kbd/skeleton). The `Empty`
//! size propagates to Title/Description through
//! `MountCx::empty_size`, mirroring the `[&_[data-slot=...]]`
//! descendant selectors.
//!
//! `className` overrides are not parsed (manifest cannot express
//! arbitrary classes); size rungs and `variant` props cover the
//! exercised surface. `EmptyMedia`'s tile rotation/scale and the
//! `mb-6` margin are approximated (cpui has no margins/rotation —
//! the margin becomes a 24px spacer row, tiles keep size/offset).

use cpui::Ui;
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

fn str_prop<'a>(props: &'a Value, key: &str, default: &'a str) -> &'a str {
    props.get(key).and_then(Value::as_str).unwrap_or(default)
}

fn render_children(ui: &mut Ui<'_>, children: &[Node], cx: &mut MountCx) {
    for child in children {
        render_node(ui, child, cx, false);
    }
}

/// `Empty` — centered column. Size rungs (md: = ≥768px applies at the
/// 1440px story viewport): compact `min-h-64 gap-4 p-6 md:p-10`,
/// default/hero `gap-6 p-6 md:p-12`.
pub fn render_empty(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let size = str_prop(props, "size", "default");
    let size_static: &'static str = match size {
        "compact" => "compact",
        "hero" => "hero",
        _ => "default",
    };
    let prev = cx.empty_size;
    cx.empty_size = Some(size_static);

    let mut col = ui
        .column()
        .w_fill()
        .items_center()
        .justify_center()
        .gap(24.0)
        .p(if size_static == "compact" { 40.0 } else { 48.0 });
    if size_static == "compact" {
        col = col.min_h(256.0).gap(16.0);
    }
    col.children(|ui| render_children(ui, children, cx));

    cx.empty_size = prev;
}

/// `EmptyHeader` — `max-w-sm` centered column. The 4px gap covers
/// the Web leg's `[data-slot=empty-title]+&` mt-1 on the
/// description; the media's `mb-6` spacer is sized down to 20px so
/// media→title still totals 24px.
pub fn render_header(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    ui.column()
        .max_w(384.0)
        .items_center()
        .gap(4.0)
        .children(|ui| render_children(ui, children, cx));
}

/// `EmptyTitle` — `font-semibold`; text-xl=20px, compact 17px,
/// hero `sm:text-3xl`=30px at the story viewport.
pub fn render_title(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    let label: String = children.iter().map(Node::text_content).collect();
    if !children.iter().all(|c| matches!(c, Node::Text { .. })) {
        render_children(ui, children, cx);
        return;
    }
    let size = match cx.empty_size {
        Some("compact") => 17.0,
        Some("hero") => 30.0,
        _ => 20.0,
    };
    ui.text(label)
        .text_size(size)
        .font_semibold()
        .text_color(cx.tokens.foreground);
}

/// `EmptyDescription` — `text-sm text-muted-foreground`; compact
/// rung drops to 13px (`text-[0.8125rem]`).
pub fn render_description(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    let label: String = children.iter().map(Node::text_content).collect();
    if !children.iter().all(|c| matches!(c, Node::Text { .. })) {
        render_children(ui, children, cx);
        return;
    }
    let size = if cx.empty_size == Some("compact") {
        13.0
    } else {
        14.0
    };
    ui.text(label)
        .text_size(size)
        .text_color(cx.tokens.muted_foreground);
}

/// `EmptyContent` — `max-w-sm gap-4 text-sm` centered column.
pub fn render_content(ui: &mut Ui<'_>, _props: &Value, children: &[Node], cx: &mut MountCx) {
    ui.column()
        .max_w(384.0)
        .items_center()
        .gap(16.0)
        .children(|ui| render_children(ui, children, cx));
}

/// `EmptyMedia` — `relative mb-6`; `variant="icon"` adds two
/// decorative backing tiles behind the content (rotation/scale
/// approximated — see module docs).
pub fn render_media(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let variant = str_prop(props, "variant", "default");
    let t = cx.tokens;
    ui.stack().children(|ui| {
        if variant == "icon" {
            // 36px tiles scaled 0.84 → 30.24px, card bg + 1px border,
            // offset ∓2px horizontally (rotation approximated away).
            for dir in [1.0f32, -1.0] {
                ui.container(
                    cpui::Style::default()
                        .size(30.24, 30.24)
                        .rounded(6.0)
                        .bg(t.card)
                        .border(1.0, t.border)
                        .offset(if dir > 0.0 { 2.0 } else { -2.0 }, 0.0),
                )
                .children(|_| {});
            }
        }
        // The content box is `emptyMediaVariants`: `icon` → a
        // size-9 (36px) bordered card tile centering its children;
        // `default` → transparent, shrink-to-content.
        if variant == "icon" {
            ui.row()
                .size(36.0, 36.0)
                .items_center()
                .justify_center()
                .rounded(6.0)
                .border(1.0, t.border)
                .bg(t.card)
                .children(|ui| render_children(ui, children, cx));
        } else {
            ui.row().children(|ui| render_children(ui, children, cx));
        }
    });
    // `mb-6` minus the header's 4px gap — cpui has no margins, so a
    // spacer row keeps the geometry (see module docs).
    ui.row().h(20.0).children(|_| {});
}

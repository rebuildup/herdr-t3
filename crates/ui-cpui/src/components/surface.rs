//! CPUI ports of the loading surfaces in `src/components/surfaceLayout.tsx`
//! (issue #913).
//!
//! `SurfaceLoadingRows`: `flex flex-col gap-1.5` of rows
//! (`flex items-center gap-2 px-1.5 py-1.5`) each holding a `Skeleton`
//! pill `h-3 w-10` plus a second pill `h-3` at w-3/5|2/5|1/2 cycling by
//! index; `role="status"` + `aria-label={label}` + sr-only label.
//!
//! `SurfaceSkeletonRows`: `SurfaceGroup` (`rounded-xl border
//! border-border/60 bg-card/40`, `p-3 gap-2.5`) `role="status"
//! aria-label="Loading"` with up to 4 lines of pill `size-4` + bar
//! `h-3.5` at w-2/3|1/2|3/5|2/5.
//!
//! Skeleton fill is `bg-muted-foreground/15` with the `animate-skeleton`
//! pulse; both surfaces get a full-size canvas overlay carrying
//! `Role::Status` + the aria label.

use cpui::accesskit::Role;
use cpui::{Sizing, Ui};
use serde_json::Value;
use std::f32::consts::TAU;

use crate::manifest::Node;
use crate::mount::MountCx;
use crate::tokens::RADIUS_XL;

/// One pulsing skeleton bar. `w` is a [`Sizing`] so percentage widths
/// (`w-3/5` etc.) resolve against the row like the Web flex layout.
fn skeleton(ui: &mut Ui<'_>, cx: &MountCx, w: impl Into<Sizing>, h: f32, pill: bool) {
    let elapsed = ui.elapsed().as_secs_f32();
    // animate-skeleton: 2.4s opacity pulse (matches ui.skeleton()'s
    // 0.75..1.0 strength envelope).
    let strength = 0.75 + 0.25 * (elapsed * TAU / 2.4).cos();
    let mut el = ui
        .container(cpui::Style::default().w(w).h(h))
        .bg(cx.tokens.skeleton.alpha(cx.tokens.skeleton.a * strength));
    el = if pill {
        el.rounded_full()
    } else {
        el.rounded(4.0)
    };
    el.children(|_| {});
}

fn status_overlay(ui: &mut Ui<'_>, label: &str) {
    ui.canvas(Sizing::FILL, Sizing::FILL)
        .aria_role(Role::Status)
        .aria_label(label.to_string())
        .paint(|_| {});
}

pub fn render_loading_rows(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let label = props
        .get("label")
        .and_then(Value::as_str)
        .unwrap_or("Loading")
        .to_string();
    let rows = props.get("rows").and_then(Value::as_u64).unwrap_or(4) as usize;
    // w-3/5, w-2/5, w-1/2 cycle (i % 3).
    const FRACTIONS: [f32; 3] = [0.6, 0.4, 0.5];

    ui.request_repaint();
    ui.stack().children(|ui| {
        ui.column().w_fill().gap(6.0).children(|ui| {
            for i in 0..rows {
                ui.row()
                    .w_fill()
                    .items_center()
                    .gap(8.0)
                    .px(6.0)
                    .py(6.0)
                    .children(|ui| {
                        skeleton(ui, cx, 40.0, 12.0, true);
                        skeleton(ui, cx, Sizing::Percent(FRACTIONS[i % 3]), 12.0, true);
                    });
            }
        });
        status_overlay(ui, &label);
    });
}

pub fn render_skeleton_rows(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let rows = props.get("rows").and_then(Value::as_u64).unwrap_or(3) as usize;
    // SKELETON_LINES widths: w-2/3, w-1/2, w-3/5, w-2/5 (capped at 4).
    const FRACTIONS: [f32; 4] = [2.0 / 3.0, 0.5, 0.6, 0.4];

    ui.request_repaint();
    ui.stack().children(|ui| {
        let mut group = ui
            .column()
            .w_fill()
            .p(12.0)
            .gap(10.0)
            .rounded(RADIUS_XL)
            .border(1.0, cx.tokens.border.alpha(0.6))
            .bg(cx.tokens.card.alpha(0.4));
        group = group.overflow_hidden();
        group.children(|ui| {
            for &frac in FRACTIONS.iter().take(rows.min(4)) {
                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                    skeleton(ui, cx, 16.0, 16.0, true);
                    skeleton(ui, cx, Sizing::Percent(frac), 14.0, false);
                });
            }
        });
        status_overlay(ui, "Loading");
    });
}

//! CPUI port of `src/components/ui/skeleton.tsx` (issue #935).
//!
//! Spec source: `bg-muted-foreground/15` + `motion-safe:animate-skeleton`
//! pulse; shapes `block` (rounded-sm), `card` (rounded-lg),
//! `pill` (rounded-full). Geometry comes from className on the Web
//! side — the manifest expresses it via `w`/`h`/`class` hints mapped
//! in `mount.rs` props (`width`, `height`, `radius`).

use cpui::Ui;
use serde_json::Value;

use super::overlay::{prop_f32, prop_str};
use crate::mount::MountCx;

/// `Skeleton` — pulsing placeholder block.
pub fn render_skeleton(
    ui: &mut Ui<'_>,
    props: &Value,
    _children: &[crate::manifest::Node],
    cx: &mut MountCx,
) {
    let t = cx.tokens;
    let shape = prop_str(props, "shape").unwrap_or("block");
    let w = prop_f32(props, "width").unwrap_or(120.0);
    let h = prop_f32(props, "height").unwrap_or(16.0);
    let elapsed = ui.elapsed().as_secs_f32();
    // animate-skeleton: 2.4s opacity pulse (same envelope as
    // surface.rs skeleton bars).
    let strength = 0.75 + 0.25 * (elapsed * std::f32::consts::TAU / 2.4).cos();
    let mut el = ui
        .container(cpui::Style::default().w(w).h(h))
        .bg(t.skeleton.alpha(t.skeleton.a * strength));
    el = match shape {
        "card" => el.rounded(8.0),
        "pill" => el.rounded_full(),
        _ => el.rounded(2.0),
    };
    drop(el);
}

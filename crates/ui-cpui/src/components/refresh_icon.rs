//! CPUI port of `src/components/ui/refresh-icon.tsx` `RefreshIcon`
//! (issue #935).
//!
//! Spec source: lucide `RefreshCw` at `stroke-width: 2` in a 24px
//! viewBox, sized `size-3/3.5/4/5` (12/14/16/20px) or inherited.
//! `refreshing` adds `visible-animate-spin` — approximated by
//! elapsed-time rotation like `spinner.rs`.
//!
//! The glyph is painted on a canvas (cpui's built-in `IconName::
//! Refresh` is a different mark); the lucide path is sampled into
//! polylines — arcs via endpoint→center conversion, `H`/`V` as
//! lines. Counts as the component's icon asset for the Asset axis.

use cpui::{Color, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;

const VIEW: f32 = 24.0;

/// SVG arc endpoint parameterization (spec F.6.5):
/// (rx, ry, x-axis-rotation°, large-arc, sweep, x, y).
#[derive(Clone, Copy)]
struct SvgArc {
    rx: f32,
    ry: f32,
    x_axis_rot: f32,
    large_arc: bool,
    sweep: bool,
    x: f32,
    y: f32,
}

/// One sampled subpath of the lucide refresh-cw `d` attribute.
#[derive(Clone, Copy)]
enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Arc(SvgArc),
}

const fn arc(rx: f32, ry: f32, rot: f32, large: bool, sweep: bool, x: f32, y: f32) -> Seg {
    Seg::Arc(SvgArc {
        rx,
        ry,
        x_axis_rot: rot,
        large_arc: large,
        sweep,
        x,
        y,
    })
}

/// The four subpaths of lucide `refresh-cw` (absolute coords).
const PATH: &[&[Seg]] = &[
    // M3 12 a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74 L21 8
    &[
        Seg::Move(3.0, 12.0),
        arc(9.0, 9.0, 0.0, false, true, 12.0, 3.0),
        arc(9.75, 9.75, 0.0, false, true, 18.74, 5.74),
        Seg::Line(21.0, 8.0),
    ],
    // M21 3v5h-5 → M21 3 V8 H16
    &[
        Seg::Move(21.0, 3.0),
        Seg::Line(21.0, 8.0),
        Seg::Line(16.0, 8.0),
    ],
    // M21 12 a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74 L3 16
    &[
        Seg::Move(21.0, 12.0),
        arc(9.0, 9.0, 0.0, false, true, 12.0, 21.0),
        arc(9.75, 9.75, 0.0, false, true, 5.26, 18.26),
        Seg::Line(3.0, 16.0),
    ],
    // M8 16H3v5 → M8 16 H3 V21
    &[
        Seg::Move(8.0, 16.0),
        Seg::Line(3.0, 16.0),
        Seg::Line(3.0, 21.0),
    ],
];

/// Endpoint→center arc conversion (SVG spec F.6.5), sampled to a
/// polyline in viewBox coordinates.
fn arc_points(from: (f32, f32), a: SvgArc, out: &mut Vec<(f32, f32)>) {
    let (x1, y1) = from;
    let (x2, y2) = (a.x, a.y);
    let (rx, ry, x_axis_rot, large_arc, sweep) =
        (a.rx, a.ry, a.x_axis_rot, a.large_arc, a.sweep);
    if rx == 0.0 || ry == 0.0 || (x1 == x2 && y1 == y2) {
        out.push((x2, y2));
        return;
    }
    let phi = x_axis_rot.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx = (x1 - x2) * 0.5;
    let dy = (y1 - y2) * 0.5;
    let x1p = cos_p * dx + sin_p * dy;
    let y1p = -sin_p * dx + cos_p * dy;
    let mut rx = rx.abs();
    let mut ry = ry.abs();
    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let num = (rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p).max(0.0);
    let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
    let mut coef = (num / den).sqrt();
    if large_arc == sweep {
        coef = -coef;
    }
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;

    let angle = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let dot = ux * vx + uy * vy;
        let len = (ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt();
        let mut a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            a = -a;
        }
        a
    };
    let theta1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dtheta = angle(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f32::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f32::consts::TAU;
    }
    let steps = (dtheta.abs() / 0.25).ceil().max(2.0) as usize;
    for i in 1..=steps {
        let t = theta1 + dtheta * (i as f32 / steps as f32);
        let (s_t, c_t) = t.sin_cos();
        out.push((
            cx + rx * c_t * cos_p - ry * s_t * sin_p,
            cy + rx * c_t * sin_p + ry * s_t * cos_p,
        ));
    }
}

fn stroke_width(size: f32) -> f32 {
    (size / VIEW * 2.0).max(1.0)
}

fn paint_glyph(p: &mut cpui::Painter<'_>, size: f32, color: Color, rotation: f32) {
    let scale = size / VIEW;
    let (sin_r, cos_r) = rotation.sin_cos();
    let cx = size / 2.0;
    let cy = size / 2.0;
    let map = |(x, y): (f32, f32)| -> (f32, f32) {
        // viewBox → element px, centered, then rotate about center.
        let px = x * scale - size / 2.0 + cx;
        let py = y * scale - size / 2.0 + cy;
        let dx = px - cx;
        let dy = py - cy;
        (cx + dx * cos_r - dy * sin_r, cy + dx * sin_r + dy * cos_r)
    };
    let width = stroke_width(size);
    for sub in PATH {
        let mut cur: Option<(f32, f32)> = None;
        for seg in *sub {
            match *seg {
                Seg::Move(x, y) => cur = Some((x, y)),
                Seg::Line(x, y) => {
                    if let Some(from) = cur {
                        p.line(map(from), map((x, y)), width, color);
                    }
                    cur = Some((x, y));
                }
                Seg::Arc(a) => {
                    if let Some(from) = cur {
                        let mut pts = Vec::new();
                        arc_points(from, a, &mut pts);
                        let mut prev = from;
                        for pt in pts {
                            p.line(map(prev), map(pt), width, color);
                            prev = pt;
                        }
                        cur = Some((a.x, a.y));
                    }
                }
            }
        }
    }
}

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    // cva sizes xs/sm/md/lg → 12/14/16/20px; no size prop → lucide's
    // implicit 24px svg.
    let size = match props.get("size").and_then(Value::as_str) {
        Some("xs") => 12.0,
        Some("sm") => 14.0,
        Some("lg") => 20.0,
        Some("md") => 16.0,
        _ => 24.0,
    };
    let refreshing = props
        .get("refreshing")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let color = cx.tokens.foreground;

    let paint_glyph_flag = !(cx.drop_asset && cx.asset_drop_index == Some(cx.component_index));
    if paint_glyph_flag {
        cx.assets_icon += 1;
    }
    if refreshing {
        ui.request_repaint();
    }
    let rotation = if refreshing {
        ui.elapsed().as_secs_f32() * std::f32::consts::TAU / 1.0
    } else {
        0.0
    };
    // Decorative icon — aria-hidden on the Web leg, so no role.
    ui.canvas(size, size)
        .paint(move |p| {
            if paint_glyph_flag {
                paint_glyph(p, size, color, rotation);
            }
        });
}

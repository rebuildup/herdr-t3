//! `PaintOp` → `cpui::Frame` — the CPUI consumption half of the
//! `terminal-render@1` contract (issue #938). Mirrors
//! `crates/terminal-view/src/painter.rs` (the GPUI painter): same op
//! order, same baseline convention, same skip-on-unparseable semantics.
//!
//! Used from `ui.custom(..).paint(|frame| ..)` — the canvas `Painter`
//! lacks stroke/pixels, so the terminal takes the `Frame` path.

use cpui::{FontKind, Frame, Rect as CpRect};
use terminal_render::{ImageRef, PaintOp, Rect};

use super::style::{parse_color, parse_font_spec};

/// Resolves a `DrawImage` op to raw RGBA pixels. Implementations own
/// the decode/cache (kitty placement tables, background-image decode);
/// the painter only blits what it returns. `None` → op skipped.
pub trait ImageSource {
    /// `(width, height, rgba)` in *source* pixels; `src`/`alpha` carry
    /// the op's crop and opacity, already resolved by the caller.
    fn rgba(&mut self, image: &ImageRef, alpha: f64) -> Option<(u32, u32, Vec<u8>)>;
}

/// What one `paint_ops` pass skipped — recorded so missing coverage is
/// visible instead of silently absent (AGENTS.md: no silent pass).
#[derive(Debug, Default, Clone, Copy)]
pub struct PaintStats {
    /// `draw_image` ops skipped for lack of an [`ImageSource`].
    pub images_skipped: u32,
}

fn shifted(r: &Rect, base: (f32, f32)) -> CpRect {
    CpRect::new(
        r.x as f32 + base.0,
        r.y as f32 + base.1,
        r.w as f32,
        r.h as f32,
    )
}

/// Draw `ops` (scene coordinates) onto `frame` with the scene origin at
/// `base`. `font_kind` selects the registered font stack the scene's
/// `fill_text` font strings resolve to (terminal family, not UI font).
/// `cell_h` is the scene's cell height in px — used to clamp nothing
/// today but kept for parity with the GPUI painter's signature and the
/// upcoming selection/underline passes.
///
/// `Clear` ops are no-ops: every CPUI frame repaints the whole custom
/// area, so the canvas is already "clear" (same reasoning as the GPUI
/// painter).
pub fn paint_ops(
    frame: &mut Frame<'_>,
    ops: &[PaintOp],
    base: (f32, f32),
    _cell_h: f64,
    font_kind: FontKind,
    images: Option<&mut dyn ImageSource>,
) -> PaintStats {
    let clip = frame.bounds();
    let mut stats = PaintStats::default();
    let mut images = images;
    for op in ops {
        paint_op(frame, op, base, font_kind, clip, &mut images, &mut stats);
    }
    stats
}

#[allow(clippy::too_many_arguments)]
fn paint_op(
    frame: &mut Frame<'_>,
    op: &PaintOp,
    base: (f32, f32),
    font_kind: FontKind,
    clip: CpRect,
    images: &mut Option<&mut dyn ImageSource>,
    stats: &mut PaintStats,
) {
    match op {
        PaintOp::Clear { .. } => {}
        PaintOp::FillRect { rect, color, alpha } => {
            let Some(mut c) = parse_color(color) else {
                return;
            };
            c.a *= (*alpha).clamp(0.0, 1.0) as f32;
            if c.a <= 0.0 {
                return;
            }
            frame.rect(shifted(rect, base), c);
        }
        PaintOp::StrokeRect {
            rect,
            color,
            line_width,
        } => {
            let Some(c) = parse_color(color) else {
                return;
            };
            let w = (*line_width).max(0.0) as f32;
            if w <= 0.0 {
                return;
            }
            let r = shifted(rect, base);
            let shapes = cpui::Stroke::rounded_rect(r, 0.0);
            frame.stroke(&shapes, w, c, clip);
        }
        PaintOp::FillText {
            x,
            y,
            text,
            font,
            color,
            alpha,
        } => {
            if text.is_empty() {
                return;
            }
            let Some(parsed) = parse_font_spec(font, font_kind) else {
                return;
            };
            let Some(mut c) = parse_color(color) else {
                return;
            };
            c.a *= (*alpha).clamp(0.0, 1.0) as f32;
            if c.a <= 0.0 {
                return;
            }
            // `y` is already a baseline in scene px — `frame.text`
            // takes the baseline directly, no line-box inversion
            // needed (the GPUI painter converts because
            // ShapedLine::paint wants a line box top).
            frame.text(parsed.font, (*x as f32 + base.0, *y as f32 + base.1), text.as_str(), c, clip);
        }
        PaintOp::DrawImage {
            image,
            src: _,
            dst,
            alpha,
            repeat: _,
            clip: op_clip,
        } => {
            let Some(src) = images.as_deref_mut() else {
                stats.images_skipped += 1;
                return;
            };
            let Some((w, h, rgba)) = src.rgba(image, *alpha) else {
                return;
            };
            let area = shifted(dst, base);
            let img_clip = match op_clip {
                Some(r) => shifted(r, base).intersect(clip),
                None => clip,
            };
            frame.pixels_scaled(area, w, h, &rgba, img_clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_rect_and_shifted_map_scene_coords() {
        let r = Rect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        };
        let a = CpRect::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32);
        assert_eq!((a.x, a.y, a.w, a.h), (1.0, 2.0, 3.0, 4.0));
        let b = shifted(&r, (10.0, 20.0));
        assert_eq!((b.x, b.y), (11.0, 22.0));
    }

    #[test]
    fn image_ref_variants_serialize() {
        // Guard the contract shape the painter matches on.
        let k = ImageRef::Kitty {
            id: 1,
            generation: 2,
        };
        assert!(serde_json::to_string(&k).unwrap().contains("kitty"));
    }
}

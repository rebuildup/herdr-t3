//! CPUI port of `src/components/ThemeModeTiles.tsx` (issue #937) —
//! the Settings → Appearance mode tiles (System/Light/Dark).
//!
//! The Web wireframe is an absolutely-positioned composition of
//! token-colored panes; CPUI has no absolute layout, so each tile's
//! preview is painted in a single canvas using the same fractional
//! geometry and the same `PREVIEW_COLORS` palettes (hardcoded hex —
//! they are preview art, not theme tokens). `system` paints the
//! light/dark split; clip-path halves become two half-width panes.
//! The active tile's `ring-2 ring-inset ring-ring` becomes a 2px
//! primary border; `aria-pressed` has no AccessKit equivalent here
//! (same approximation as `ui/toggle`).

use cpui::accesskit::Role;
use cpui::{Color, Painter, Rect, Sizing, Ui};
use serde_json::Value;

use super::overlay::{prop_str, surface};
use crate::manifest::Node;
use crate::mount::MountCx;

struct PreviewColors {
    canvas: Color,
    sidebar: Color,
    surface: Color,
    accent_surface: Color,
    message_surface: Color,
    message_action: Color,
}

fn preview(mode: &str) -> PreviewColors {
    // PREVIEW_COLORS verbatim from ThemeModeTiles.tsx.
    if mode == "dark" {
        PreviewColors {
            canvas: Color::hex(0x000000),
            sidebar: Color::hex(0x0d0d0d),
            surface: Color::hex(0x171717),
            accent_surface: Color::hex(0xffffff).alpha(0.04),
            message_surface: Color::hex(0x1c1c1c),
            message_action: Color::hex(0x5b8cff),
        }
    } else {
        PreviewColors {
            canvas: Color::hex(0xfafafa),
            sidebar: Color::hex(0xf4f4f5),
            surface: Color::hex(0xffffff),
            accent_surface: Color::hex(0xf4f4f5),
            message_surface: Color::hex(0xf4f4f5),
            message_action: Color::hex(0x3b5bdb),
        }
    }
}

/// One wireframe pane painted into `x0..x0+w` of an `h`-tall region —
/// the fractional layout of `WireframePane`, simplified (inset
/// shadows become flat fills; status-row dots keep their colors).
fn rr(
    p: &mut Painter<'_>,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    fx: f32,
    fy: f32,
    fw: f32,
    fh: f32,
    rad: f32,
    col: Color,
) {
    p.rounded(
        Rect::new(x0 + fx * w, y0 + fy * h, fw * w, fh * h),
        rad.min(fw * w / 2.0).min(fh * h / 2.0),
        col,
    );
}

/// One wireframe pane painted into `x0..x0+w` / `y0..y0+h` — the
/// fractional layout of `WireframePane`, simplified (inset shadows
/// become flat fills; status-row dots keep their colors).
fn paint_pane(
    p: &mut Painter<'_>,
    c: &PreviewColors,
    line: Color,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
) {
    rr(p, x0, y0, w, h, 0.0, 0.0, 1.0, 1.0, 0.0, c.canvas);
    rr(p, x0, y0, w, h, 0.0, 0.0, 0.22, 1.0, 0.0, c.sidebar);
    rr(p, x0, y0, w, h, 0.03, 0.08, 0.16, 0.08, 4.0, c.surface);
    rr(
        p,
        x0,
        y0,
        w,
        h,
        0.03,
        0.22,
        0.16,
        0.07,
        4.0,
        c.accent_surface,
    );
    rr(
        p,
        x0,
        y0,
        w,
        h,
        0.03,
        0.32,
        0.16,
        0.07,
        4.0,
        c.message_surface.alpha(0.7),
    );
    rr(
        p,
        x0,
        y0,
        w,
        h,
        0.03,
        0.42,
        0.16,
        0.07,
        4.0,
        c.message_surface.alpha(0.5),
    );
    rr(
        p,
        x0,
        y0,
        w,
        h,
        0.72,
        0.11,
        0.24,
        0.09,
        8.0,
        c.message_surface,
    );
    rr(p, x0, y0, w, h, 0.27, 0.28, 0.34, 0.05, 2.0, line);
    rr(p, x0, y0, w, h, 0.27, 0.38, 0.26, 0.05, 2.0, line);
    // Bottom input bar.
    rr(p, x0, y0, w, h, 0.26, 0.85, 0.68, 0.15, 6.0, c.surface);
    rr(
        p,
        x0,
        y0,
        w,
        h,
        0.29,
        0.895,
        0.10,
        0.026,
        999.0,
        line.alpha(0.7),
    );
    let d = h * 0.087;
    let cx = x0 + 0.845 * w;
    let cy = y0 + h * 0.925;
    p.rounded(
        Rect::new(cx - d / 2.0, cy - d / 2.0, d, d),
        d / 2.0,
        c.message_action,
    );
    // Right card with three status rows.
    rr(p, x0, y0, w, h, 0.75, 0.08, 0.20, 0.46, 8.0, c.surface);
    for row in 0..3 {
        let fy = 0.10 + row as f32 * 0.30;
        let dot = match row {
            0 => Color::hex(0x34d399),
            1 => c.message_action,
            _ => Color::hex(0xfbbf24),
        };
        let dd = h * 0.052;
        p.rounded(
            Rect::new(x0 + 0.772 * w, y0 + fy * h, dd, dd),
            dd / 2.0,
            dot.alpha(0.55),
        );
        rr(p, x0, y0, w, h, 0.815, fy + 0.015, 0.095, 0.03, 2.0, line);
    }
}

/// `ModeWireframe` — 140px rounded preview; `system` splits the
/// canvas into light/dark halves.
fn wireframe(ui: &mut Ui<'_>, mode: &str, border: Color) {
    let light = preview("light");
    let dark = preview("dark");
    let line = Color::hex(0x7f7f7f).alpha(0.25);
    ui.canvas(Sizing::FILL, 140.0).rounded(8.0).paint(move |p| {
        let (w, h) = p.size();
        // border-border/60 frame painted as a 1px inset ring.
        p.rounded(Rect::new(0.0, 0.0, w, h), 8.0, border);
        match mode {
            "system" => {
                let half = (w - 2.0) / 2.0;
                paint_pane(p, &light, line, 1.0, 1.0, half, h - 2.0);
                paint_pane(p, &dark, line, 1.0 + half + 1.0, 1.0, half, h - 2.0);
            }
            "dark" => paint_pane(p, &dark, line, 1.0, 1.0, w - 2.0, h - 2.0),
            _ => paint_pane(p, &light, line, 1.0, 1.0, w - 2.0, h - 2.0),
        }
    });
}

const MODES: [(&str, &str, &str); 3] = [
    ("system", "System", "Follow the system appearance"),
    ("light", "Light", "Use light mode"),
    ("dark", "Dark", "Use dark mode"),
];

fn tile(ui: &mut Ui<'_>, cx: &MountCx, mode: &str, label: &str, aria: &str, active: bool) {
    let t = cx.tokens;
    surface(ui, Role::Button, aria, true, false, |ui| {
        let el = ui.column().w_fill().gap(6.0).p(8.0).rounded(12.0);
        let el = if active {
            el.border(2.0, t.primary).bg(t.accent.alpha(0.3))
        } else {
            el.border(1.0, t.border.alpha(0.7)).bg(t.card.alpha(0.6))
        };
        el.children(|ui| {
            wireframe(ui, mode, t.border.alpha(0.6));
            let color = if active {
                t.foreground
            } else {
                t.muted_foreground
            };
            ui.row().w_fill().justify_center().children(|ui| {
                drop(
                    ui.text(label.to_string())
                        .text_size(12.0)
                        .font_medium()
                        .text_color(color),
                );
            });
        });
    });
}

/// `ThemeModeTiles` — `role="group" aria-label="Appearance mode"`
/// grid of three mode tiles.
pub fn render_tiles(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let mode = prop_str(props, "mode").unwrap_or("system").to_string();
    surface(ui, Role::Group, "Appearance mode", true, false, |ui| {
        ui.row().w_fill().gap(12.0).children(|ui| {
            for &(m, label, aria) in &MODES {
                tile(ui, cx, m, label, aria, mode == m);
            }
        });
    });
}

//! CPUI port of `src/components/ui/toggle.tsx` `Toggle` and
//! `toggle-group.tsx` `ToggleGroup`/`ToggleGroupItem` (issue #935).
//!
//! Spec source: `toggleVariants` cva. Heights are the `sm:` (≥640px)
//! rungs since story viewports are 1440px: compact=28, default=32,
//! lg=36, segmented=24, sm=28, xs=24. `px-[calc(--spacing(n)-1px)]`
//! resolves to 3/5/7/9px per rung (segmented px-2.5=10px); `rounded-md`
//! =6px except default/lg (`rounded-lg`=8px) and pill (`rounded-full`,
//! px-3=12px which tailwind-merge lets override the size padding).
//! Text is `sm:text-sm`=14px except compact/segmented/xs (`text-xs`=12px).
//!
//! Variants (static, unpressed): default=transparent fg-foreground,
//! pill=transparent fg-muted-foreground, ghost=transparent fg-
//! foreground, outline=border-input bg-background (dark bg-input/32),
//! segmented=transparent fg-muted-foreground. Pressed (`pressed` or
//! `defaultPressed` prop → Web `data-pressed`): bg input/64 + fg
//! accent-foreground (default), bg accent (ghost), bg background fg
//! foreground (segmented), outline keeps border + input/64.
//! Disabled: opacity-64 (ghost: opacity-100 fg-muted-foreground).
//!
//! `ToggleGroup` supplies `{size, variant}` context to children —
//! resolved size defaults to `segmented` when the group variant is
//! segmented, else `default`. The container mirrors the segmented
//! `gap-0.5 rounded-lg bg-input/40 p-0.5` chrome; other variants add
//! only `gap-0.5`. Orientation `vertical` → column.
//!
//! The canvas overlay carries `Role::Button` + label (Base UI Toggle
//! renders `<button aria-pressed>` → Web role "button"). Pressed state
//! is not observable in the evidence vocabulary; clicks record
//! `click:{label}` like Button.

use cpui::accesskit::Role;
use cpui::{Color, CursorIcon, Key, Sizing, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};
use crate::tokens::{Tokens, RADIUS, RADIUS_FULL};

#[derive(Clone, Copy)]
struct SizeSpec {
    h: f32,
    min_w: f32,
    px: f32,
    radius: f32,
    font: f32,
}

fn size_spec(size: &str) -> SizeSpec {
    // (h, min_w, px, radius, font) — sm-viewport values.
    match size {
        "compact" => SizeSpec {
            h: 28.0,
            min_w: 28.0,
            px: 3.0,
            radius: 6.0,
            font: 12.0,
        },
        "lg" => SizeSpec {
            h: 36.0,
            min_w: 36.0,
            px: 9.0,
            radius: RADIUS,
            font: 14.0,
        },
        "segmented" => SizeSpec {
            h: 24.0,
            min_w: 0.0,
            px: 10.0,
            radius: 6.0,
            font: 12.0,
        },
        "sm" => SizeSpec {
            h: 28.0,
            min_w: 28.0,
            px: 5.0,
            radius: 6.0,
            font: 14.0,
        },
        "xs" => SizeSpec {
            h: 24.0,
            min_w: 24.0,
            px: 3.0,
            radius: 6.0,
            font: 12.0,
        },
        _ => SizeSpec {
            h: 32.0,
            min_w: 32.0,
            px: 7.0,
            radius: RADIUS,
            font: 14.0,
        },
    }
}

struct VariantLook {
    fg: Color,
    border: Option<Color>,
    bg: Option<Color>,
    hover_bg: Option<Color>,
    pressed_bg: Option<Color>,
    pressed_fg: Option<Color>,
    disabled_opacity: f32,
    disabled_fg: Option<Color>,
}

fn variant_look(variant: &str, t: &Tokens, dark: bool) -> VariantLook {
    let mut look = VariantLook {
        fg: t.foreground,
        border: None,
        bg: None,
        hover_bg: Some(t.accent),
        pressed_bg: Some(t.input.alpha(0.64)),
        pressed_fg: Some(t.accent_foreground),
        disabled_opacity: 0.64,
        disabled_fg: None,
    };
    match variant {
        "pill" => {
            look.fg = t.muted_foreground;
            look.pressed_fg = Some(t.foreground);
        }
        "ghost" => {
            look.pressed_bg = Some(t.accent);
            look.pressed_fg = Some(t.accent_foreground);
            look.disabled_opacity = 1.0;
            look.disabled_fg = Some(t.muted_foreground);
        }
        "outline" => {
            look.border = Some(t.input);
            look.bg = Some(if dark { t.input.alpha(0.32) } else { t.popover });
            look.hover_bg = Some(if dark {
                t.input.alpha(0.64)
            } else {
                t.accent.alpha(0.5)
            });
            look.pressed_bg = Some(if dark { t.input } else { t.input.alpha(0.64) });
        }
        "segmented" => {
            look.fg = t.muted_foreground;
            look.hover_bg = Some(if dark {
                t.input.alpha(0.32)
            } else {
                t.background.alpha(0.55)
            });
            look.pressed_bg = Some(if dark {
                t.input.alpha(0.72)
            } else {
                t.background
            });
            look.pressed_fg = Some(t.foreground);
        }
        _ => {}
    }
    look
}

fn resolve_variant<'a>(
    explicit: Option<&'a str>,
    ctx: Option<(&'static str, &'static str)>,
) -> &'a str {
    explicit.unwrap_or(match ctx {
        Some((variant, _)) => variant,
        None => "default",
    })
}

fn resolve_size<'a>(
    explicit: Option<&'a str>,
    ctx: Option<(&'static str, &'static str)>,
) -> &'a str {
    explicit.unwrap_or(match ctx {
        Some((_, size)) => size,
        None => "default",
    })
}

/// `Toggle` / `ToggleGroupItem` — same render; group context supplies
/// unresolved size/variant.
pub fn render_toggle(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let group = cx.toggle_group;
    let variant = resolve_variant(props.get("variant").and_then(Value::as_str), group);
    let size = resolve_size(props.get("size").and_then(Value::as_str), group);
    let pressed = props
        .get("pressed")
        .or_else(|| props.get("defaultPressed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let label: String = children.iter().map(Node::text_content).collect();
    let look = variant_look(variant, &cx.tokens, cx.dark);
    let spec = size_spec(size);
    // pill overrides: rounded-full px-3 font-normal (tailwind-merge lets
    // variant padding win over the size rung).
    let (radius, px, font) = if variant == "pill" {
        (RADIUS_FULL, 12.0, 14.0)
    } else {
        (spec.radius, spec.px, spec.font)
    };

    let fg = if pressed {
        look.pressed_fg.unwrap_or(look.fg)
    } else if disabled {
        look.disabled_fg.unwrap_or(look.fg)
    } else {
        look.fg
    };

    ui.stack().disabled(disabled).children(|ui| {
        let mut row = ui
            .row()
            .h(spec.h)
            .min_w(spec.min_w)
            .px(px)
            .gap(8.0)
            .rounded(radius)
            .items_center()
            .justify_center();
        if let Some(bg) = if pressed { look.pressed_bg } else { look.bg } {
            row = row.bg(bg);
        }
        if let Some(border) = look.border {
            row = row.border(1.0, border);
        }
        row = row.hover(move |s| match look.hover_bg {
            Some(c) => s.bg(c),
            None => s,
        });
        row = row.opacity(if disabled { look.disabled_opacity } else { 1.0 });
        let (_, response) = row.children_with_response(|ui| {
            if children.iter().all(|c| matches!(c, Node::Text { .. })) {
                let text = ui.text(label.clone()).text_size(font).text_color(fg);
                if variant != "pill" {
                    text.font_medium();
                }
            } else {
                for child in children {
                    render_node(ui, child, cx, false);
                }
            }
        });
        if !disabled && response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }

        let canvas = ui
            .canvas(Sizing::FILL, Sizing::FILL)
            .rounded(radius)
            .aria_role(Role::Button)
            .aria_label(label.clone())
            .keys(&[Key::Space, Key::Enter])
            .paint(|_| {});
        let activated = !disabled
            && (canvas.clicked()
                || ui.key_pressed_on(&canvas, Key::Space)
                || ui.key_pressed_on(&canvas, Key::Enter));
        if activated {
            cx.events.push(format!("click:{label}"));
        }
    });
}

/// `ToggleGroup` — container chrome plus `{size, variant}` context for
/// descendant `Toggle`/`ToggleGroupItem` nodes.
pub fn render_group(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let variant = props
        .get("variant")
        .and_then(Value::as_str)
        .unwrap_or("segmented");
    let variant_static: &'static str = match variant {
        "default" => "default",
        "pill" => "pill",
        "ghost" => "ghost",
        "outline" => "outline",
        "segmented" => "segmented",
        _ => "default",
    };
    let size: &'static str = match props.get("size").and_then(Value::as_str) {
        Some("compact") => "compact",
        Some("default") => "default",
        Some("lg") => "lg",
        Some("segmented") => "segmented",
        Some("sm") => "sm",
        Some("xs") => "xs",
        _ => {
            if variant == "segmented" {
                "segmented"
            } else {
                "default"
            }
        }
    };
    let vertical = props
        .get("orientation")
        .and_then(Value::as_str)
        .unwrap_or("horizontal")
        == "vertical";

    let prev = cx.toggle_group;
    cx.toggle_group = Some((variant_static, size));

    // Base UI ToggleGroup.Root renders `role="group"` around its
    // items; the Web runner observes it with the concatenated child
    // text as label. The canvas sits below the items (declared first)
    // so it carries the role without intercepting pointer input.
    let group_label: String = children.iter().map(Node::text_content).collect();
    ui.stack().children(|ui| {
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .aria_role(Role::Group)
            .aria_label(group_label.clone())
            .paint(|_| {});
        let container = if vertical { ui.column() } else { ui.row() };
        let mut container = container.gap(2.0);
        if variant == "segmented" {
            container = container
                .rounded(RADIUS)
                .bg(cx.tokens.input.alpha(0.4))
                .p(2.0);
        }
        container.children(|ui| {
            for child in children {
                render_node(ui, child, cx, false);
            }
        });
    });

    cx.toggle_group = prev;
}

//! CPUI port of `src/components/ui/button.tsx` `Button` (issue #913).
//!
//! Spec source: `buttonVariants` cva — base `relative inline-flex
//! items-center justify-center gap-2 whitespace-nowrap rounded-[8px]
//! border font-medium`, `--control-radius` 8px, `disabled:opacity-64`.
//! Heights are the `sm:` (≥640px) values since story viewports are
//! 1440px: xs=h-6/px-2/text-xs, sm=h-7/px-2.5, default=h-8/px-3,
//! lg=h-9/px-3.5, xl=h-10/px-4 (px minus the 1px optical correction
//! baked into the cva `calc(--spacing(n)-1px)`).
//!
//! Structure: a styled row (background/border/hover/active look) plus a
//! full-size canvas overlay carrying `Role::Button` + label so the
//! a11y tree matches the Web leg. The canvas is topmost and owns
//! pointer/keyboard activation; the row owns the visuals. Known diffs
//! vs Web are recorded in `docs/migration/cpui-components.md`.

use cpui::accesskit::Role;
use cpui::{CursorIcon, Key, Sizing, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};
use crate::tokens::{Tokens, RADIUS};

#[derive(Clone, Copy)]
pub(crate) struct ButtonLook {
    pub(crate) bg: Option<cpui::Color>,
    pub(crate) border: Option<cpui::Color>,
    pub(crate) fg: cpui::Color,
    pub(crate) hover_bg: Option<cpui::Color>,
    pub(crate) active_bg: Option<cpui::Color>,
}

#[derive(Clone, Copy)]
pub(crate) struct SizeSpec {
    pub(crate) h: f32,
    /// Fixed square width for `icon-*` sizes (`size-N` both axes);
    /// `None` lets text buttons size to content.
    pub(crate) w: Option<f32>,
    pub(crate) px: f32,
    pub(crate) font: f32,
    /// `gap-*` between children: base `gap-2`, `xs`/`compact` `gap-1`,
    /// `sm` rung `gap-1.5`.
    pub(crate) gap: f32,
}

pub(crate) fn size_spec(size: &str) -> SizeSpec {
    // Icon sizes are `size-N` squares; the story viewport is ≥sm so the
    // `sm:` (desktop) rung applies — same convention as the text rungs.
    let icon = |w: f32| SizeSpec {
        h: w,
        w: Some(w),
        px: 0.0,
        font: 14.0,
        gap: 8.0,
    };
    match size {
        "icon-xs" => icon(24.0),
        "icon-sm" | "icon-sm-pill" => icon(28.0),
        "icon" => icon(32.0),
        "icon-lg" => icon(36.0),
        "icon-micro" => icon(20.0),
        "icon-tiny" => icon(16.0),
        "icon-xl" => icon(40.0),
        "xs" => SizeSpec {
            h: 24.0,
            w: None,
            px: 7.0,
            font: 12.0,
            gap: 4.0,
        },
        "sm" => SizeSpec {
            h: 28.0,
            w: None,
            px: 9.0,
            font: 14.0,
            gap: 6.0,
        },
        "lg" => SizeSpec {
            h: 36.0,
            w: None,
            px: 13.0,
            font: 14.0,
            gap: 8.0,
        },
        "xl" => SizeSpec {
            h: 40.0,
            w: None,
            px: 15.0,
            font: 16.0,
            gap: 8.0,
        },
        // "default" and unmapped sizes (*-pill, multiline, micro,
        // compact) fall back to the default rung; diffs are ledgered.
        _ => SizeSpec {
            h: 32.0,
            w: None,
            px: 11.0,
            font: 14.0,
            gap: 8.0,
        },
    }
}

pub(crate) fn variant_look(variant: &str, t: &Tokens, dark: bool) -> ButtonLook {
    use cpui::Color;
    let transparent = None;
    match variant {
        "secondary" => ButtonLook {
            bg: Some(t.secondary),
            border: transparent,
            fg: t.secondary_foreground,
            hover_bg: Some(t.secondary.alpha(0.9)),
            active_bg: Some(t.secondary.alpha(0.8)),
        },
        "outline" => {
            // dark: bg-input/32, hover bg-input/64; light: bg-popover,
            // hover bg-accent/50 (buttonVariants outline classes).
            let (bg, hover) = if dark {
                (Some(t.input.alpha(0.32)), Some(t.input.alpha(0.64)))
            } else {
                (Some(t.popover), Some(t.accent.alpha(0.5)))
            };
            ButtonLook {
                bg,
                border: Some(t.input),
                fg: t.foreground,
                hover_bg: hover,
                active_bg: None,
            }
        }
        // ghost-muted / ghost-destructive share the ghost chrome
        // (transparent, accent hover); the muted fg and the hover
        // fg→foreground/destructive swap are approximated — recorded
        // pixel diff (issue #939).
        "ghost" | "ghost-muted" | "ghost-destructive" => ButtonLook {
            bg: transparent,
            border: transparent,
            fg: if variant == "ghost" {
                t.foreground
            } else {
                t.muted_foreground
            },
            hover_bg: Some(t.accent),
            active_bg: Some(t.accent),
        },
        "destructive" => ButtonLook {
            bg: Some(t.destructive),
            border: Some(t.destructive),
            fg: Color::hex(0xffffff),
            hover_bg: Some(t.destructive.alpha(0.9)),
            active_bg: None,
        },
        "link" => ButtonLook {
            bg: transparent,
            border: transparent,
            fg: t.primary,
            hover_bg: None,
            active_bg: None,
        },
        // "default" and unmapped variants.
        _ => ButtonLook {
            bg: Some(t.primary),
            border: Some(t.primary),
            fg: t.primary_foreground,
            hover_bg: Some(t.primary.alpha(0.9)),
            active_bg: None,
        },
    }
}

pub fn render(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let variant = props
        .get("variant")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let size = props
        .get("size")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let label: String = children.iter().map(Node::text_content).collect();
    // Web leg: `aria-label` wins over the text content for the
    // accessible name; the painted label stays the children text.
    let acc_name = props
        .get("ariaLabel")
        .or_else(|| props.get("aria-label"))
        .and_then(Value::as_str)
        .unwrap_or(label.as_str())
        .to_string();
    let look = variant_look(variant, &cx.tokens, cx.dark);
    let spec = size_spec(size);

    ui.stack().disabled(disabled).children(|ui| {
        let mut row = ui
            .row()
            .h(spec.h)
            .px(spec.px)
            .gap(spec.gap)
            // Bare text/icon children inherit the rung's font size;
            // the all-text branch overrides per element anyway.
            .text_size(spec.font)
            .rounded(RADIUS)
            .items_center()
            .justify_center();
        if let Some(w) = spec.w {
            row = row.w(w);
        }
        if let Some(bg) = look.bg {
            row = row.bg(bg);
        }
        if let Some(border) = look.border {
            row = row.border(1.0, border);
        }
        row = row.hover(move |s| match look.hover_bg {
            Some(c) => s.bg(c),
            None => s,
        });
        row = row.active(move |s| match look.active_bg {
            Some(c) => s.bg(c),
            None => s,
        });
        if disabled {
            row = row.opacity(0.64);
        }
        // `buttonVariants` `[&_svg]:-mx-0.5` — descendant icons lose
        // 2px of layout margin on each side (cpui has no negative
        // margins; icon painters read `MountCx::in_button_icon`).
        let prev_in_button_icon = cx.in_button_icon;
        cx.in_button_icon = true;
        let (_, response) = row.children_with_response(|ui| {
            if children.iter().all(|c| matches!(c, Node::Text { .. })) {
                ui.text(label.clone())
                    .text_size(spec.font)
                    .text_color(look.fg)
                    .font_medium();
            } else {
                for child in children {
                    match child {
                        // `font-medium` is on the button element, so
                        // mixed icon+label content keeps it too.
                        Node::Text { text } => {
                            drop(
                                ui.text(text.clone())
                                    .text_size(spec.font)
                                    .text_color(look.fg)
                                    .font_medium(),
                            );
                        }
                        _ => render_node(ui, child, cx, false),
                    }
                }
            }
        });
        cx.in_button_icon = prev_in_button_icon;
        if !disabled && response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }

        // Semantic + interaction surface: full-size canvas on top.
        let canvas = ui
            .canvas(Sizing::FILL, Sizing::FILL)
            .rounded(RADIUS)
            .aria_role(Role::Button)
            .aria_label(acc_name)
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

//! CPUI port of `src/components/ui/collapsible-section-header.tsx`
//! `CollapsibleSectionHeader` (issue #935).
//!
//! Spec source: a full-width button row —
//! `flex h-8 w-full items-center gap-2 rounded-md text-left text-xs
//! font-medium`; padding `px-2` (panel variant `ps-2 pe-2.5`),
//! leading-chevron mode adds `pe-[var(--sidebar-row-content-inset)]`
//! = 10px right padding. Children label truncates (`min-w-0
//! truncate`); a `h-px min-w-2 flex-1` rule in the tone's line color
//! fills the gap (invisible when an accessory is present); the
//! disclosure chevron is `size-3` (12px) `ChevronDown`, rotated -90°
//! when collapsed (→ `IconName::ChevronRight`, the same lucide
//! geometry).
//!
//! Tones map label/line colors: muted = sidebar-muted-foreground +
//! sidebar-border/50, emphasized = sidebar-foreground/80 +
//! sidebar-foreground/25, accent = primary + primary/50, warning =
//! warning-foreground + warning-foreground/25. `aria-expanded` is
//! not observable; the accessory prop is rendered only when given
//! as a string (manifest props are JSON — ReactNode accessories are
//! a documented gap).
//!
//! The chevron counts as the component's icon asset.

use cpui::accesskit::Role;
use cpui::{Color, CursorIcon, IconName, Key, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::{render_node, MountCx};

struct Tone {
    label: Color,
    line: Color,
}

fn tone(name: &str, t: &crate::tokens::Tokens) -> Tone {
    match name {
        "emphasized" => Tone {
            label: t.sidebar_foreground.alpha(0.8),
            line: t.sidebar_foreground.alpha(0.25),
        },
        "accent" => Tone {
            label: t.primary,
            line: t.primary.alpha(0.5),
        },
        "warning" => Tone {
            label: t.warning_foreground,
            line: t.warning_foreground.alpha(0.25),
        },
        _ => Tone {
            label: t.sidebar_muted_foreground,
            line: t.sidebar_border.alpha(0.5),
        },
    }
}

fn render_chevron(ui: &mut Ui<'_>, expanded: bool, color: Color, paint: bool) {
    if paint {
        ui.icon(if expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(12.0)
        .text_color(color);
    }
}

pub fn render(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    let expanded = props
        .get("expanded")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tone_name = props
        .get("tone")
        .and_then(Value::as_str)
        .unwrap_or("muted");
    let panel = props
        .get("variant")
        .and_then(Value::as_str)
        .unwrap_or("default")
        == "panel";
    let leading = props
        .get("chevron")
        .and_then(Value::as_str)
        .unwrap_or("trailing")
        == "leading";
    let accessory = props.get("accessory").and_then(Value::as_str);
    let label: String = children.iter().map(Node::text_content).collect();
    // The accessory is a text node inside the <button>, so it
    // contributes to the accessible name ("Panel with count3").
    let aria_label = match accessory {
        Some(acc) => format!("{label}{acc}"),
        None => label.clone(),
    };
    let t = cx.tokens;
    let tone = tone(tone_name, &t);

    let paint_icon = !(cx.drop_asset && cx.asset_drop_index == Some(cx.component_index));
    if paint_icon {
        cx.assets_icon += 1;
    }

    ui.stack().w_fill().children(|ui| {
        let mut row = ui
            .row()
            .w_fill()
            .h(32.0)
            .gap(8.0)
            .rounded(6.0)
            .items_center();
        // px-2 = 8px both sides; panel = ps-2 pe-2.5 (8/10);
        // leading chevron = px-2 + pe-10 (row-content-inset) —
        // coincidentally the same 8/10 insets.
        row = if panel || leading {
            row.pl(8.0).pr(10.0)
        } else {
            row.px(8.0)
        };
        let all_text = children.iter().all(|c| matches!(c, Node::Text { .. }));
        let (_, response) = row.children_with_response(|ui| {
            if leading {
                render_chevron(ui, expanded, tone.label, paint_icon);
            }
            // Label span: min-w-0 truncate — single-line clip.
            if all_text {
                ui.text(label.clone())
                    .text_size(12.0)
                    .font_medium()
                    .text_color(tone.label);
            } else {
                for child in children {
                    render_node(ui, child, cx, false);
                }
            }
            // Rule: h-px min-w-2 flex-1 (Sizing::FILL grows it).
            // With an accessory the Web leg keeps the span but
            // `invisible` — it still claims the flex space, so we
            // paint it fully transparent rather than dropping it.
            ui.container(
                cpui::Style::default()
                    .h(1.0)
                    .min_w(8.0)
                    .w(cpui::Sizing::FILL)
                    .bg(if accessory.is_some() {
                        tone.line.alpha(0.0)
                    } else {
                        tone.line
                    }),
            )
            .children(|_| {});
            if let Some(acc) = accessory {
                ui.text(acc)
                    .text_size(12.0)
                    .font_medium()
                    .text_color(t.sidebar_muted_foreground);
            }
            if !leading {
                render_chevron(ui, expanded, tone.label, paint_icon);
            }
        });
        if response.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }

        let canvas = ui
            .canvas(cpui::Sizing::FILL, cpui::Sizing::FILL)
            .rounded(6.0)
            .aria_role(Role::Button)
            .aria_label(aria_label.clone())
            .keys(&[Key::Space, Key::Enter])
            .paint(|_| {});
        let activated = canvas.clicked()
            || ui.key_pressed_on(&canvas, Key::Space)
            || ui.key_pressed_on(&canvas, Key::Enter);
        if activated {
            cx.events.push(format!("click:{aria_label}"));
        }
    });
}

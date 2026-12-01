//! CPUI port of `src/components/ui/input.tsx` `Input` (issue #931).
//!
//! Spec source: the control span — `relative inline-flex w-full
//! rounded-lg border border-input bg-background shadow-xs/5`, inner
//! input `h-7.5 px-[calc(--spacing(3)-1px)] leading-7.5 sm:text-sm`
//! (1440px story viewport is ≥640px so the `sm:` values apply),
//! `disabled:opacity-64`, `placeholder:text-placeholder`,
//! `focus-visible:ring-[3px] ring-ring/24 ring-inset`.
//! Sizes (sm: values): compact h-7/px-9/text-xs, sm h-6.5/px-9,
//! default h-7.5/px-11, lg h-8.5/px-11; `font="mono"` → font-mono
//! tabular-nums.
//!
//! Structure mirrors `button.rs`: styled container + full-size canvas
//! overlay carrying `Role::TextBox` + accessible name. Text editing,
//! IME composition and the focus-visible ring animation are not wired
//! yet — recorded in `docs/migration/cpui-components.md`.

use cpui::accesskit::Role;
use cpui::{CursorIcon, Sizing, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;
use crate::tokens::{Tokens, RADIUS};

#[derive(Clone, Copy)]
struct SizeSpec {
    h: f32,
    px: f32,
    font: f32,
    radius: f32,
}

fn size_spec(size: &str) -> SizeSpec {
    match size {
        "compact" => SizeSpec {
            h: 28.0,
            px: 9.0,
            font: 12.0,
            radius: 6.0,
        },
        "sm" => SizeSpec {
            h: 26.0,
            px: 9.0,
            font: 14.0,
            radius: RADIUS,
        },
        "lg" => SizeSpec {
            h: 34.0,
            px: 11.0,
            font: 14.0,
            radius: RADIUS,
        },
        _ => SizeSpec {
            h: 30.0,
            px: 11.0,
            font: 14.0,
            radius: RADIUS,
        },
    }
}

fn placeholder_color(t: &Tokens) -> cpui::Color {
    t.placeholder
}

pub fn render(ui: &mut Ui<'_>, props: &Value, children: &[Node], cx: &mut MountCx) {
    render_as(ui, props, children, cx, Role::TextInput, false);
}

/// Shared control surface with an explicit AccessKit role. `dismiss`
/// adds the 1×1 "Dismiss" button Base UI's Combobox input emits for
/// focus management (seen by the Web observer inside open comboboxes).
pub fn render_as(
    ui: &mut Ui<'_>,
    props: &Value,
    _children: &[Node],
    cx: &mut MountCx,
    role: Role,
    dismiss: bool,
) {
    let size = props
        .get("size")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let mono = props
        .get("font")
        .and_then(Value::as_str)
        .unwrap_or("default")
        == "mono";
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let value = props.get("value").and_then(Value::as_str).unwrap_or("");
    let placeholder = props
        .get("placeholder")
        .and_then(Value::as_str)
        .unwrap_or("");

    let t = &cx.tokens;
    let spec = size_spec(size);
    let shown = if value.is_empty() { placeholder } else { value };
    let shown_color = if value.is_empty() {
        placeholder_color(t)
    } else {
        t.foreground
    };
    // Web leg: `aria-label` wins over placeholder; values are not part
    // of the input's accessible name.
    let acc_name = props
        .get("ariaLabel")
        .or_else(|| props.get("aria-label"))
        .and_then(Value::as_str)
        .unwrap_or(placeholder);

    // The web control is `w-full`: in a column it fills the container
    // width; in a row each item shares space equally (flex-grow).
    ui.stack().w_fill().disabled(disabled).children(|ui| {
        let mut row = ui
            .row()
            .w_fill()
            .h(spec.h)
            .px(spec.px)
            .rounded(spec.radius)
            .border(1.0, t.input)
            .bg(t.background)
            .items_center();
        if disabled {
            row = row.opacity(0.64);
        }
        row.children(|ui| {
            if !shown.is_empty() {
                let mut text = ui.text(shown.to_string()).text_size(spec.font);
                text = text.text_color(shown_color);
                if mono {
                    text = text.mono();
                }
                drop(text);
            }
        });
        // Semantic surface: full-size canvas on top.
        ui.canvas(Sizing::FILL, Sizing::FILL)
            .aria_role(role)
            .aria_label(acc_name.to_string())
            .paint(|_| {});
        if dismiss {
            ui.canvas(1.0, 1.0)
                .aria_role(Role::Button)
                .aria_label("Dismiss".to_string())
                .paint(|_| {});
        }
        if !disabled {
            ui.set_cursor(CursorIcon::Text);
        }
    });
}

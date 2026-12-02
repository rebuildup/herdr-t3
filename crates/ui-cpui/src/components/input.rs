//! CPUI port of `src/components/ui/input.tsx` `Input` (issues #931, #952).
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
//! `Input` mounts cpui's real `ui.text_input` widget (#952): editing,
//! IME composition, selection, clipboard and the focus ring come from
//! the framework. The four T3 size rungs map onto the widget's three
//! `Size` slots by pinning all three `control_height_*` theme fields to
//! the rung height inside a per-instance theme clone — no global theme
//! change, so other components' evidence is unaffected. Editing state
//! lives in `MountCx.inputs` (keyed by `component_index`), the static
//! mount's stand-in for React state.
//!
//! `render_as` (the `AutocompleteInput` combobox path) keeps the
//! static styled-container + `role` surrogate: the combobox role is
//! not expressible through `ui.text_input`, which hardcodes
//! `Role::TextInput`.

use std::cell::RefCell;
use std::rc::Rc;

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

/// Theme clone scoped to one input: the widget reads control metrics,
/// colors and radius from `ui.ctx.theme` while its element mounts, so
/// pinning the T3 rung values here reproduces the spec without
/// touching the app-wide theme.
fn scoped_theme(ui: &Ui<'_>, t: &Tokens, spec: SizeSpec) -> cpui::Theme {
    let mut theme = ui.theme();
    // All three slots pinned to the rung height — `Size` picks one of
    // them but every choice yields `spec.h`.
    theme.control_height_sm = spec.h;
    theme.control_height = spec.h;
    theme.control_height_lg = spec.h;
    theme.font_size_sm = spec.font;
    theme.font_size = spec.font;
    // Medium padding = spacing * 1.75 * (10/14) = spacing * 1.25.
    theme.spacing = spec.px / 1.25;
    theme.radius = spec.radius;
    // Control span: `bg-background`, `border-input`.
    theme.surface = t.background;
    theme.border = t.input;
    theme.border_strong = t.input;
    // `placeholder:text-placeholder`; `has-disabled:opacity-64`.
    theme.muted_foreground = t.placeholder;
    theme.disabled_opacity = 0.64;
    theme
}

/// Next editing-state slot for a text widget: `(component_index,
/// ordinal)` so several inputs inside one component stay independent.
fn next_input_state(cx: &mut MountCx, props: &Value) -> Rc<RefCell<String>> {
    if cx.input_component != cx.component_index {
        cx.input_component = cx.component_index;
        cx.input_ordinal = 0;
    }
    cx.input_ordinal += 1;
    let key = (cx.component_index, cx.input_ordinal);
    cx.inputs
        .entry(key)
        .or_insert_with(|| {
            Rc::new(RefCell::new(
                props
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            ))
        })
        .clone()
}

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let size = props
        .get("size")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let read_only = props
        .get("readOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_password = props.get("type").and_then(Value::as_str) == Some("password");
    let placeholder = props
        .get("placeholder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let max_length = props
        .get("maxLength")
        .and_then(Value::as_u64)
        .map(|v| v as usize);

    let t = cx.tokens;
    let spec = size_spec(size);

    let theme = scoped_theme(ui, &t, spec);
    // The Web control is two elements: a bordered `<span>` (border-box,
    // `spec.h + 2`) wrapping a bare `<input>` (`spec.h`). Model it as an
    // outer chrome column + the real widget inset by the border, so the
    // widget's reported bounds equal the inner input's.
    let mut widget_theme = theme.clone();
    widget_theme.border = t.input.alpha(0.0);
    widget_theme.border_strong = t.input.alpha(0.0);
    // `has-disabled:opacity-64` lives on the Web wrapper span — the
    // outer column carries it so border and text dim together.
    widget_theme.disabled_opacity = 1.0;
    // Widget text x = widget_x + border(1) + pad.0; with the widget
    // inset 1px by the wrapper border, pad.0 must be `spec.px - 1` to
    // keep glyphs at the Web position (span border + input px).
    widget_theme.spacing = (spec.px - 1.0) / 1.25;

    // Editing state persists across frames via MountCx (React-state
    // stand-in); seeded once from the `value` prop.
    let state = next_input_state(cx, props);

    let mut wrap = ui
        .column()
        .w_fill()
        .h(spec.h + 2.0)
        .rounded(spec.radius)
        .border(1.0, t.input)
        .bg(t.background);
    if disabled {
        wrap = wrap.opacity(0.64);
    }
    wrap.children(|ui| {
        // `with_theme` swaps `ctx.theme` only while the element mounts:
        // `set_theme` would settle the frame and multiply every rebuild
        // by `MAX_PASSES` (vendor/cpui/PATCH.md).
        ui.with_theme(widget_theme, |ui| {
            let mut value = state.borrow_mut();
            {
                let el = ui.text_input(&mut value).placeholder(placeholder.as_str());
                let el = el
                    .when(disabled, |el| el.disabled(true))
                    .when(read_only, |el| el.read_only())
                    .when(is_password, |el| el.password())
                    .when_some(max_length, |el, n| el.max_length(n));
                // Web leg: `aria-label` wins over placeholder; values are not
                // part of the input's accessible name.
                let acc_name = props
                    .get("ariaLabel")
                    .or_else(|| props.get("aria-label"))
                    .and_then(Value::as_str)
                    .unwrap_or(placeholder.as_str());
                let el = if acc_name.is_empty() {
                    el
                } else {
                    el.aria_label(acc_name)
                };
                // Element mounts (and `Widget::show` reads the scoped
                // theme) on drop.
                drop(el);
            }
        });
    });
}

/// `Textarea` (`ui/input.tsx`): `controlClass` — `w-full rounded-md
/// border border-input bg-background px-2.5 py-1.5 text-sm
/// placeholder:text-muted-foreground` + `min-h-20 resize-y`; `rows`
/// maps to the widget's `multiline` row count. Editing state shares
/// the `next_input_state` ordinal scheme with `render`.
pub fn render_textarea(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let read_only = props
        .get("readOnly")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let placeholder = props
        .get("placeholder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let rows = props
        .get("rows")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .unwrap_or(2)
        .max(1);

    let t = cx.tokens;
    let state = next_input_state(cx, props);
    let theme = scoped_theme_textarea(ui, &t);

    ui.with_theme(theme, |ui| {
        let mut value = state.borrow_mut();
        {
            let el = ui.textarea(&mut value).placeholder(placeholder.as_str());
            let el = el
                .multiline(rows)
                .when(disabled, |el| el.disabled(true))
                .when(read_only, |el| el.read_only());
            let acc_name = props
                .get("ariaLabel")
                .or_else(|| props.get("aria-label"))
                .and_then(Value::as_str)
                .unwrap_or(placeholder.as_str());
            let el = if acc_name.is_empty() {
                el
            } else {
                el.aria_label(acc_name)
            };
            drop(el);
        }
    });
}

/// Theme clone for `Textarea`: `text-sm` (14px), `px-2.5` (10px) →
/// `spacing * 1.25 = 10` at Medium padding, `py-1.5` (6px) →
/// `(control_height - line) / 2 = 6`, `rounded-md` = radius - 2px,
/// `border-input`/`bg-background`/`placeholder:text-muted-foreground`.
fn scoped_theme_textarea(ui: &Ui<'_>, t: &Tokens) -> cpui::Theme {
    let mut theme = ui.theme();
    theme.control_height_sm = 32.0;
    theme.control_height = 32.0;
    theme.control_height_lg = 32.0;
    theme.font_size_sm = 14.0;
    theme.font_size = 14.0;
    theme.spacing = 8.0;
    theme.radius = 6.0;
    theme.surface = t.background;
    theme.border = t.input;
    theme.border_strong = t.input;
    theme.muted_foreground = t.placeholder;
    theme.disabled_opacity = 0.64;
    theme
}

/// Shared control surface with an explicit AccessKit role — used by
/// `AutocompleteInput`, whose Web leg renders a combobox-role input
/// the `ui.text_input` widget cannot express. Static surrogate only:
/// no editing state (recorded diff, issue #952 scope is `ui.input`).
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
    // width; in a row each item shares space equally (flex-grow). Same
    // wrapper-span + inner-input split as `render`: the chrome column is
    // `spec.h + 2`, the semantic canvas covers only the inner `spec.h`
    // region so reported bounds equal the Web `<input>`'s.
    let mut wrap = ui
        .column()
        .w_fill()
        .h(spec.h + 2.0)
        .rounded(spec.radius)
        .border(1.0, t.input)
        .bg(t.background);
    if disabled {
        wrap = wrap.opacity(0.64);
    }
    wrap.children(|ui| {
        ui.stack().w_fill().h(spec.h).children(|ui| {
            ui.row()
                .w_fill()
                .h(spec.h)
                .px(spec.px)
                .items_center()
                .children(|ui| {
                    if !shown.is_empty() {
                        let mut text = ui.text(shown.to_string()).text_size(spec.font);
                        text = text.text_color(shown_color);
                        if mono {
                            text = text.mono();
                        }
                        drop(text);
                    }
                });
            // Semantic surface: the inner input's rect.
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
    });
}

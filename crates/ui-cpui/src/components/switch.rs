//! CPUI port of `src/components/ui/switch.tsx` `Switch` (issue #935).
//!
//! Spec source: Base UI `Switch.Root` + `Thumb` — track
//! `inline-flex h-[thumb+2px] w-[thumb*2-2px] rounded-full p-[2px]`,
//! checked `bg-primary`, unchecked `bg-input`, mixed `bg-input` with a
//! centered 70%-opacity thumb, disabled `opacity-64`. Thumb is
//! `size-[thumb-2px] bg-background` (dark unchecked `bg-muted-foreground`),
//! checked translates `thumb-4px` to the right.
//!
//! Thumb sizes at the story viewport (≥640px `sm:` values):
//! `default` → 16px (track 30×18), `sm` → 14px (track 26×16).
//!
//! Base UI renders `role="switch"` + `aria-checked`; cpui emits
//! `Role::Switch` on a full-size canvas overlay (toggled state is not
//! observable in the evidence vocabulary — recorded diff).
//! `pressed`/`mixed`/`checked` props map to the static render states;
//! `defaultChecked`/`onCheckedChange` are uncontrolled on the Web leg
//! and have no manifest-observable effect — clicks record
//! `toggle:{label}` events for delivery parity only.

use cpui::accesskit::Role;
use cpui::{CursorIcon, Place, Sizing, Ui};
use serde_json::Value;

use crate::manifest::Node;
use crate::mount::MountCx;
use crate::tokens::RADIUS_FULL;

#[derive(Clone, Copy)]
struct SwitchSpec {
    thumb: f32,
    track_w: f32,
    track_h: f32,
}

fn spec(size: &str) -> SwitchSpec {
    // sm: [--thumb-size:--spacing(4|3.5)] at ≥640px.
    let thumb = if size == "sm" { 14.0 } else { 16.0 };
    SwitchSpec {
        thumb,
        track_w: thumb * 2.0 - 2.0,
        track_h: thumb + 2.0,
    }
}

pub fn render(ui: &mut Ui<'_>, props: &Value, _children: &[Node], cx: &mut MountCx) {
    let size = props
        .get("size")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let checked = props
        .get("checked")
        .or_else(|| props.get("defaultChecked"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mixed = props.get("mixed").and_then(Value::as_bool).unwrap_or(false);
    let disabled = props
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let spec = spec(size);
    let t = cx.tokens;
    let track_bg = if checked { t.primary } else { t.input };
    let thumb_bg = if !checked && !cx.dark {
        t.background
    } else if !checked {
        t.muted_foreground
    } else {
        t.background
    };
    let thumb_size = spec.thumb - 2.0;
    // data-checked: translate-x = thumb-4; mixed centers it.
    let travel = if mixed {
        (spec.thumb - 4.0) / 2.0
    } else if checked {
        spec.thumb - 4.0
    } else {
        0.0
    };

    ui.stack().disabled(disabled).children(|ui| {
        let mut track = ui
            .container(
                cpui::Style::default()
                    .w(spec.track_w)
                    .h(spec.track_h)
                    .rounded(RADIUS_FULL)
                    .p(2.0),
            )
            .bg(track_bg);
        if disabled {
            track = track.opacity(0.64);
        }
        track.children(|ui| {
            ui.row()
                .size(thumb_size, thumb_size)
                .offset(travel, 0.0)
                .rounded(RADIUS_FULL)
                .bg(thumb_bg)
                .when(mixed, |el| el.opacity(0.7))
                .children(|_| {});
        });

        let canvas = ui
            .canvas(Sizing::FILL, Sizing::FILL)
            .rounded(RADIUS_FULL)
            .aria_role(Role::Switch)
            .paint(|_| {});
        if !disabled && canvas.clicked() {
            cx.events.push("toggle:switch".to_string());
        }
        if !disabled && canvas.hovered() {
            ui.set_cursor(CursorIcon::Pointer);
        }

        // Base UI Switch.Root renders a visually-hidden
        // `<input type="checkbox">` for form participation; the Web
        // runner observes it as a 1x1 `textbox` node at the page
        // origin. Mirror that node so the Structure axis stays at
        // parity — it is out of flow and never intercepts input.
        ui.overlay(Place::At(0.0, 0.0)).children(|ui| {
            ui.canvas(1.0, 1.0).aria_role(Role::TextInput).paint(|_| {});
        });
    });
}

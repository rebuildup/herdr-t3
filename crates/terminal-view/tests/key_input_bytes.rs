//! Byte-level regression for issue #736: a GPUI Enter keystroke must
//! reach the pane as the encoder's `0x0D` (CR), not as a raw `0x0A`
//! (LF) delivered through the IME `insertText` path.
//!
//! macOS GPUI reports `key="enter"`, `key_char=Some("\n")`. Before the
//! fix `key_input` copied `key_char` into `KeyInput.key`, so the
//! surface's `bypasses_key_encoder` treated Enter as printable text:
//! `key_down` emitted nothing and GPUI's unhandled-key fallback called
//! `replace_text_in_range("\n")` — `input_text` forwards `0x0A`
//! verbatim. Raw-key readers (claude's trust dialog) expect CR.

use gpui::{Keystroke, Modifiers};
use terminal_core::SessionOptions;
use terminal_view::effects::HostAction;
use terminal_view::gpui_input::key_input;
use terminal_view::{SurfaceConfig, TerminalSurface, TextMetrics};

struct StubMetrics;

impl TextMetrics for StubMetrics {
    fn measure(&self, _text: &str, _font: &str) -> f64 {
        8.0
    }
    fn font_box(&self, font_size: f64, _font_family: &str) -> (f64, f64) {
        (font_size * 0.8, font_size * 0.25)
    }
}

fn surface() -> TerminalSurface<StubMetrics> {
    TerminalSurface::new(SessionOptions::default(), StubMetrics, SurfaceConfig::default())
        .expect("surface init")
}

fn keystroke(key: &str, key_char: Option<&str>) -> Keystroke {
    Keystroke {
        modifiers: Modifiers::default(),
        key: key.to_string(),
        key_char: key_char.map(str::to_string),
    }
}

/// The pane-bound bytes one key_down produces, via the real
/// libghostty-vt encoder.
fn pane_bytes(surface: &mut TerminalSurface<StubMetrics>, ks: &Keystroke) -> Vec<u8> {
    let input = key_input(ks, false, false);
    surface.key_down(&input).expect("key_down");
    let (actions, _requests) = surface.take_host_output();
    actions
        .into_iter()
        .filter_map(|a| match a {
            HostAction::Input { bytes } => Some(bytes),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn enter_reaches_the_pane_as_cr() {
    let mut s = surface();
    // exactly what macOS GPUI produces for the Return key
    let bytes = pane_bytes(&mut s, &keystroke("enter", Some("\n")));
    assert_eq!(bytes, b"\r");
}

#[test]
fn tab_reaches_the_pane_through_the_encoder() {
    let mut s = surface();
    let bytes = pane_bytes(&mut s, &keystroke("tab", Some("\t")));
    // legacy mode: the encoder emits HT; what matters is the encoder —
    // not the raw "\t" insertText — owns the byte
    assert_eq!(bytes, b"\t");
}

#[test]
fn printable_keys_keep_the_text_path() {
    // character keys bypass the encoder exactly like the DOM path —
    // key_down emits nothing; the bytes arrive via insertText
    // (`before_input_insert_text`), which is what GPUI's unhandled-key
    // fallback calls.
    let mut s = surface();
    let input = key_input(&keystroke("a", Some("a")), false, false);
    s.key_down(&input).expect("key_down");
    let (actions, _) = s.take_host_output();
    assert!(actions.is_empty());
    s.before_input_insert_text("a", false).expect("insert_text");
    let (actions, _) = s.take_host_output();
    let bytes: Vec<u8> = actions
        .into_iter()
        .filter_map(|a| match a {
            HostAction::Input { bytes } => Some(bytes),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(bytes, b"a");
}

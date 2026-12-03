//! Window chrome: hidden titlebar styling (local patch, ADR-0042).
//!
//! Honest subset of the Electron `titleBarStyle` contract on Windows.
//! winit cannot remove the caption while keeping the native
//! min/max/close buttons — `WindowAttributes::with_decorations(false)`
//! drops the whole non-client frame, including resize borders and snap
//! layouts — and the shell has no custom caption buttons yet, so the
//! caption itself stays decorated for now. What is applied here is the
//! DWM non-client styling the `hidden`/`titleBarOverlay` band needs
//! anyway: immersive dark mode in step with the app appearance, and
//! `DWMWA_CAPTION_COLOR` / `DWMWA_TEXT_COLOR` taken from
//! `HiddenOverlay`'s band colors. `HiddenInset` maps to the dark-mode
//! sync only; its traffic-light placement is macOS-only.
//!
//! Deferred (tracked by ADR-0042): caption removal via Win32
//! (`WS_CAPTION`/`WS_THICKFRAME` surgery), DWM frame extension into the
//! client area, themed overlay metrics, and caption-button hit-testing.
//! Until those land `TitleBarStyle::Default` remains the shipping
//! Windows chrome — the overlay band is not enabled by hoxay-cpui.

// Scope: this module. Every `unsafe` block has a `// SAFETY:` comment.
#![allow(unsafe_code)] // Win32 DWM APIs

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};

use super::appearance;
use crate::{Color, TitleBarStyle};

/// Applies the requested title bar style. `Default` keeps winit's frame.
pub(crate) fn apply_title_bar(window: &Window, style: &TitleBarStyle) {
    // `(caption, text)` colors for `HiddenOverlay`; `HiddenInset` has
    // none and only gets the dark-mode sync.
    let colors = match style {
        TitleBarStyle::Default => return,
        TitleBarStyle::HiddenInset { .. } => None,
        TitleBarStyle::HiddenOverlay {
            color,
            symbol_color,
            ..
        } => Some((*color, *symbol_color)),
    };
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // SAFETY: `hwnd` is this window's live handle on the main thread;
    // each call passes an attribute value of the size documented for it.
    unsafe {
        // Keep the caption in step with the app appearance. winit's
        // `set_theme` does the same on theme changes; setting it here
        // too keeps creation order-independent.
        let dark = i32::from(appearance::dark());
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark).cast(),
            size_of::<i32>() as u32,
        );
        if let Some((background, glyphs)) = colors {
            let caption = colorref(background);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR as u32,
                (&raw const caption).cast(),
                size_of::<u32>() as u32,
            );
            let text = colorref(glyphs);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR as u32,
                (&raw const text).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
}

/// The window's `HWND`, or `None` if the handle is not Win32.
fn hwnd(window: &Window) -> Option<HWND> {
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win) => Some(win.hwnd.get() as HWND),
        _ => None,
    }
}

/// `Color` (sRGB 0–1) as a Win32 `COLORREF` (`0x00bbggrr`).
fn colorref(color: Color) -> u32 {
    let channel = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (channel(color.b) << 16) | (channel(color.g) << 8) | channel(color.r)
}

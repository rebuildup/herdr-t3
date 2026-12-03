//! Window chrome: hidden titlebar styling (local patch, ADR-0042).
//!
//! `HiddenOverlay` implements the Electron `titleBarStyle: "hidden"` +
//! `titleBarOverlay` contract on Windows:
//!
//! - **Caption removal with retained resize/snap.** winit's
//!   `with_decorations(false)` is deliberately not used: it drops the
//!   whole non-client frame, including the resize borders and the snap
//!   layouts (Win+arrow, drag-to-edge) they provide. Instead the Win32
//!   route clears `WS_CAPTION` only — `WS_THICKFRAME`,
//!   `WS_MINIMIZEBOX`, `WS_MAXIMIZEBOX` and `WS_SYSMENU` stay — then
//!   `SetWindowPos(SWP_FRAMECHANGED)` makes Windows rebuild the frame.
//!   The remaining thick-frame border is the invisible resize border
//!   (about one `SM_CXSIZEFRAME` inset, ~8 px at 96 DPI); the top strip
//!   of it overlaps the top of the client area and still resizes.
//! - **Glass frame.** `DwmExtendFrameIntoClientArea` with -1 margins on
//!   all sides (the "sheet of glass" recipe used by Chromium-derived
//!   custom frames) keeps DWM drawing the frame, rounded corners and
//!   border hit-testing while the caption is gone. Applied once at
//!   creation; the window is still invisible then, so there is no
//!   flicker.
//! - **Drag.** No `WM_NCHITTEST` subclass is installed: winit owns the
//!   wndproc and offers no hook, but `Window::drag_window` posts
//!   `WM_NCLBUTTONDOWN`/`HTCAPTION` itself, so cpui's
//!   `Container::window_drag` regions already move the window. The
//!   ~8 px top resize border keeps native `HT*` hit-testing for free.
//! - **Caption buttons.** With the caption gone Windows draws no
//!   min/max/close, so the app draws them in the overlay band and calls
//!   `Ui::minimize_window` / `Ui::toggle_maximized` /
//!   `Ui::is_maximized` / `Ui::close_window` (wired through
//!   `FrameOutput` to `set_minimized`/`set_maximized`). This matches
//!   how Electron's overlay buttons are app-rendered rather than
//!   system-rendered.
//! - **Themed band.** `HiddenOverlay`'s `height`/`color`/
//!   `symbol_color` drive `DWMWA_CAPTION_COLOR`/`DWMWA_TEXT_COLOR` (the
//!   non-client caption colors, still used for the remaining frame
//!   parts and any system-drawn caption UI) plus immersive dark mode in
//!   step with the app appearance. `height` is the app's contract: the
//!   shell reserves that many logical pixels at the top of the client
//!   area for the drag strip and caption buttons — there is no OS
//!   inset to query, the band is entirely client-drawn.
//!
//! `HiddenInset` is a macOS style; on Windows it maps to the dark-mode
//! sync only, like before.
//!
//! Verification level: compiled for `x86_64-pc-windows-msvc` only —
//! no Windows runtime has exercised this code. The caption surgery is
//! the documented Win32 recipe, but snap layouts, snap-preview and the
//! invisible top resize strip are unverified on real Windows.

// Scope: this module. Every `unsafe` block has a `// SAFETY:` comment.
#![allow(unsafe_code)] // Win32 window-style and DWM APIs

use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetWindowLongPtrW, SetWindowPos, WS_CAPTION,
};

use super::appearance;
use crate::{Color, TitleBarStyle};

/// Applies the requested title bar style. `Default` keeps winit's frame.
/// `theme` resolves `None` `HiddenOverlay` colors to the live theme.
pub(crate) fn apply_title_bar(window: &Window, style: &TitleBarStyle, theme: &crate::Theme) {
    if matches!(style, TitleBarStyle::Default) {
        return;
    }
    let (colors, remove_caption) = chrome(style, theme);
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // SAFETY: `hwnd` is this window's live handle on the main thread;
    // each call passes an attribute value of the size documented for it.
    unsafe {
        apply_dwm(hwnd, colors);
        if remove_caption {
            strip_caption(hwnd);
        }
    }
}

/// Re-applies only the mutable DWM attributes (immersive dark mode and
/// the `HiddenOverlay` caption/text colors) — the `sync_title_bar`
/// analogue for `ThemeChanged`. The `WS_CAPTION` surgery is creation-
/// time only and must not re-run on every resize/frame.
pub(crate) fn sync_title_bar(window: &Window, style: &TitleBarStyle, theme: &crate::Theme) {
    if matches!(style, TitleBarStyle::Default) {
        return;
    }
    let (colors, _) = chrome(style, theme);
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    // SAFETY: `hwnd` is this window's live handle on the main thread.
    unsafe {
        apply_dwm(hwnd, colors);
    }
}

/// `(caption, text)` colors for `HiddenOverlay`, whether the caption is
/// removed, and early-out for `Default`. `None` color fields resolve to
/// the live theme's `surface`/`foreground` so an appearance flip
/// re-tints the DWM caption attributes on the next sync.
fn chrome(style: &TitleBarStyle, theme: &crate::Theme) -> (Option<(Color, Color)>, bool) {
    match style {
        TitleBarStyle::Default => (None, false),
        TitleBarStyle::HiddenInset { .. } => (None, false),
        TitleBarStyle::HiddenOverlay {
            color,
            symbol_color,
            ..
        } => (
            Some((
                color.unwrap_or(theme.surface),
                symbol_color.unwrap_or(theme.foreground),
            )),
            true,
        ),
    }
}

/// Sets immersive dark mode in step with the app appearance, plus the
/// `HiddenOverlay` caption/text colors when given.
///
/// # Safety
///
/// `hwnd` must be a live window owned by the calling thread; each call
/// passes an attribute value of the size documented for it.
unsafe fn apply_dwm(hwnd: HWND, colors: Option<(Color, Color)>) {
    // SAFETY: covered by the caller's contract.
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

/// Removes `WS_CAPTION` while keeping the thick resize frame, then
/// extends the DWM glass frame over the whole window.
///
/// `WS_CAPTION` (`WS_BORDER | WS_DLGFRAME`) is the only style cleared:
/// `WS_THICKFRAME`, `WS_MINIMIZEBOX`, `WS_MAXIMIZEBOX` and `WS_SYSMENU`
/// stay, so the invisible resize border, edge-snap layouts and the
/// system menu survive — unlike `with_decorations(false)`, which drops
/// the entire non-client frame.
///
/// # Safety
///
/// `hwnd` must be a live window owned by the calling thread.
unsafe fn strip_caption(hwnd: HWND) {
    // SAFETY: caller guarantees `hwnd` is live; `SetWindowLongPtrW` on
    // `GWL_STYLE` only rewrites the style bits we masked, and
    // `SetWindowPos`/`DwmExtendFrameIntoClientArea` take no ownership.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        // 0 means the call failed (a live window always has style bits);
        // writing it back would strip the whole frame.
        if style == 0 {
            return;
        }
        let _ = SetWindowLongPtrW(hwnd, GWL_STYLE, style & !(WS_CAPTION as isize));
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
        // "Sheet of glass": negative margins extend the frame across the
        // whole window so DWM keeps drawing the border, rounded corners
        // and resize hit-testing with no caption. The client area is
        // unchanged — `GetClientRect` still excludes the thick-frame
        // border, so layout metrics are unaffected.
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &raw const margins);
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

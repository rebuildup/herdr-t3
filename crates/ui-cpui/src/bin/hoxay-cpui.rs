//! `hoxay-cpui` — CPUI product host entry point (issue #1003, parent
//! #940). Opens the native hoxay shell window; bridge/store/surface
//! wiring lands in #1004–#1006.
//!
//!   cargo run -p ui-cpui --bin hoxay-cpui

use ui_cpui::product_app::ProductApp;
use ui_cpui::startup;
use ui_cpui::story_app::cpui_theme;

fn main() -> Result<(), cpui::Error> {
    // Issue #609 parity: anchor the startup clock at the earliest Rust
    // point, then mark each phase so spawn→operable stays measurable on
    // the CPUI shell like it is on Electron/GPUI.
    startup::init();
    startup::mark("app.init");

    // Window metrics mirror the shipping Electron contract
    // (`desktop/main.ts`: 1440x900, min 960x600) rather than the GPUI
    // host's dev defaults.
    let options = cpui::Options::new("hoxay")
        .size(1440.0, 900.0)
        .min_size(960.0, 600.0)
        .themes(cpui_theme(false), cpui_theme(true));

    // ADR-0042 / #1018: macOS `titleBarStyle: "hiddenInset"` — the
    // transparent titlebar with the traffic lights at the Electron
    // position inside the 52px topbar.
    #[cfg(target_os = "macos")]
    let options = options.title_bar(cpui::TitleBarStyle::HiddenInset {
        traffic_light_position: Some((16.0, 19.0)),
    });

    // ADR-0042 Windows leg: `titleBarStyle: "hidden"` +
    // `titleBarOverlay`. cpui strips `WS_CAPTION` (keeping
    // `WS_THICKFRAME`, so resize borders and snap layouts survive) and
    // extends the DWM glass frame; drag comes from the shell's
    // `.window_drag()` header strips and min/max/close are app-drawn
    // caption buttons (`shell::caption_buttons`) calling
    // `Ui::minimize_window`/`toggle_maximized`/`close_window`.
    // `height` matches the 52px topbar the shell already reserves.
    // `color`/`symbol_color` feed the remaining DWM caption attributes;
    // the band itself is client-drawn from the live theme, so these are
    // creation-time constants (dark palette) — an appearance flip
    // updates the client UI but not the DWM caption colors
    // (documented residual in `platform::windows::title_bar`).
    #[cfg(windows)]
    let options = options.title_bar(cpui::TitleBarStyle::HiddenOverlay {
        height: ui_cpui::window_chrome::TOPBAR_HEIGHT,
        color: cpui_theme(true).surface,
        symbol_color: cpui_theme(true).foreground,
    });

    // cpui::run owns event-loop + window creation; the mark lands
    // immediately before it so `window.open→view.firstFrame` stays a
    // meaningful delta.
    startup::mark("window.open");
    cpui::run(options, ProductApp::new())
}

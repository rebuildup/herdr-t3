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
    // position inside the 52px topbar. Windows keeps the decorated
    // caption: the `hidden` + `titleBarOverlay` band needs the Win32
    // caption-removal leg that is still deferred (see
    // `cpui::platform::windows::title_bar`), so `TitleBarStyle::Default`
    // stays there rather than shipping a partial chrome.
    #[cfg(target_os = "macos")]
    let options = options.title_bar(cpui::TitleBarStyle::HiddenInset {
        traffic_light_position: Some((16.0, 19.0)),
    });

    // cpui::run owns event-loop + window creation; the mark lands
    // immediately before it so `window.open→view.firstFrame` stays a
    // meaningful delta.
    startup::mark("window.open");
    cpui::run(options, ProductApp::new())
}

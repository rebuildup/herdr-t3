#[cfg(target_os = "macos")]
use cpui_render::{Font, FontSet, FontSystem};

/// `opsz` optical-size tracking contract: CoreText pins `opsz` to the render
/// size, so per-em advance must tighten as text grows past the `opsz` default.
/// Without it swash leaves `opsz` at the font default and per-em width is
/// size-independent (the pre-patch behavior this guards against).
///
/// macOS-only: the assertion needs a default UI font with an `opsz` axis
/// (SF Pro). Linux runners resolve a static default (e.g. DejaVu), where
/// per-em width is size-independent even with the patch applied.
#[cfg(target_os = "macos")]
#[test]
fn opsz_tracking_tightens_with_size() {
    let fs = FontSystem::new(&FontSet::default()).expect("font system");
    let small = fs.measure(Font::ui(12.0), "Generate") / 12.0;
    let large = fs.measure(Font::ui(24.0), "Generate") / 24.0;
    assert!(
        large < small,
        "per-em width must shrink with size (opsz): {small} vs {large}"
    );
}

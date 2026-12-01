//! CPUI port of the `ui.motion-a11y` capability (issue #939):
//! `src/lib/visibleAnimation.ts`, `src/lib/sidebarListMotion.ts`,
//! `src/lib/accessibility.ts`, `src/hooks/useMediaQuery.ts`, and the
//! OS `prefers-reduced-motion` query `crates/herdr-ui/src/motion.rs`
//! proved for the GPUI leg.
//!
//! What is portable and ported here:
//!
//! - [`parse_query`] / [`evaluate`] — the `useMediaQuery` breakpoint
//!   grammar (`sm`…`4xl`, `max-*`, `bp:max-bp` ranges, `(...)`
//!   longhands, pointer qualifiers) resolved to a structured query the
//!   host evaluates against viewport width and pointer kind. The TS
//!   hook's `matchMedia` subscription is host scope; the parse +
//!   predicate are the shared contract.
//! - [`os_reduced_motion`] — the same macOS `NSWorkspace` /
//!   Windows `SPI_GETCLIENTAREAANIMATION` queries herdr-ui uses.
//! - [`animation_running`] — the `visibleAnimation.ts` gate:
//!   `intersecting && visibilityState === "visible" && !reducedMotion`.
//!   Intersection observation, the `--visible-animation-*` CSS vars and
//!   the #420 diagnostics snapshot are DOM scope (recorded diff).
//! - [`SidebarMotionTiming`] / [`row_travel`] /
//!   [`MAX_FADED_ROWS_PER_UPDATE`] — the `sidebarListMotion.ts`
//!   constants and `--motion-*` token resolution (150ms / `ease-out`
//!   fallback). The WAAPI FLIP engine (clone fades, `node.animate`)
//!   is DOM scope; CPUI animation scheduling is #940 application
//!   work.
//! - [`SidebarAnnouncer`] — the `accessibility.ts` alternating
//!   live-region state machine: latest-state coalescing plus the
//!   deferred first write (screen readers ignore text written in the
//!   same task that inserts the region). The accesskit live-region
//!   emission is host scope.

/* ------------------------------ media queries -------------------------- */

/// `BREAKPOINTS` in `useMediaQuery.ts`.
pub const BREAKPOINTS: &[(&str, u32)] = &[
    ("2xl", 1536),
    ("3xl", 1600),
    ("4xl", 2000),
    ("lg", 1024),
    ("md", 768),
    ("sm", 640),
    ("xl", 1280),
];

fn breakpoint_px(name: &str) -> Option<u32> {
    BREAKPOINTS.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
}

/// Pointer qualifier from `(pointer: coarse|fine)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerKind {
    Coarse,
    Fine,
    /// Any other/unknown pointer — matches neither qualifier.
    Other,
}

/// Structured form of a parsed media query. Segments AND together,
/// matching `parseQuery`'s `parts.join(" and ")`.
#[derive(Debug, Clone, PartialEq)]
pub enum MediaQuery {
    /// `(min-width: Npx)` — from a bare breakpoint or `min` input.
    MinWidth(u32),
    /// `(max-width: Npx)` — `max-*` resolves to `bp - 1` like the TS.
    MaxWidth(u32),
    /// `min-width AND max-width` (`bp:max-bp` ranges, `{min,max}`).
    WidthRange { min: u32, max: u32 },
    /// `(pointer: coarse|fine)`.
    Pointer(PointerKind),
    /// A raw `( ... )` query the parser does not understand — the host
    /// may still hand it to a real media-query engine.
    Raw(String),
    /// Empty input — TS emits `(min-width: 0px)`, always true.
    Any,
}

/// Object form of `MediaQueryInput` (`{min, max, pointer}`).
#[derive(Debug, Clone, Default)]
pub struct MediaQueryInput {
    pub min: Option<u32>,
    pub max: Option<u32>,
    pub pointer: Option<PointerKind>,
}

fn resolve_min(value: u32) -> u32 {
    value
}

fn resolve_max(value: u32) -> u32 {
    value.saturating_sub(1)
}

/// `parseQuery` for the object input: ANDs whichever parts are set.
pub fn parse_input(input: &MediaQueryInput) -> Vec<MediaQuery> {
    let mut parts = Vec::new();
    if let Some(min) = input.min {
        parts.push(MediaQuery::MinWidth(resolve_min(min)));
    }
    if let Some(max) = input.max {
        parts.push(MediaQuery::MaxWidth(resolve_max(max)));
    }
    if let Some(p) = input.pointer {
        parts.push(MediaQuery::Pointer(p));
    }
    if parts.is_empty() {
        parts.push(MediaQuery::Any);
    }
    parts
}

/// `parseQuery` for the string grammar: `"("`-prefixed strings pass
/// through (parsed when they are the known longhands), otherwise the
/// `:`-separated breakpoint segments AND together.
pub fn parse_query(query: &str) -> Vec<MediaQuery> {
    if query.starts_with('(') {
        return parse_paren_query(query);
    }
    let mut parts = Vec::new();
    for segment in query.split(':') {
        if let Some(name) = segment.strip_prefix("max-") {
            if let Some(px) = breakpoint_px(name) {
                parts.push(MediaQuery::MaxWidth(resolve_max(px)));
                continue;
            }
        } else if let Some(px) = breakpoint_px(segment) {
            parts.push(MediaQuery::MinWidth(resolve_min(px)));
            continue;
        }
        // Unknown segment: the TS falls back to returning the whole
        // query string unchanged — model it as one raw part.
        return vec![MediaQuery::Raw(query.to_string())];
    }
    if parts.is_empty() {
        vec![MediaQuery::Raw(query.to_string())]
    } else {
        parts
    }
}

/// Longhand parsing for `(min-width: Npx)` / `(max-width: Npx)` /
/// `(pointer: coarse|fine)`; anything else stays `Raw`.
fn parse_paren_query(query: &str) -> Vec<MediaQuery> {
    let inner = query
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(query)
        .trim();
    if let Some(px) = inner
        .strip_prefix("min-width:")
        .and_then(|v| v.trim().strip_suffix("px"))
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        return vec![MediaQuery::MinWidth(px)];
    }
    if let Some(px) = inner
        .strip_prefix("max-width:")
        .and_then(|v| v.trim().strip_suffix("px"))
        .and_then(|v| v.trim().parse::<u32>().ok())
    {
        return vec![MediaQuery::MaxWidth(px)];
    }
    if let Some(p) = inner.strip_prefix("pointer:") {
        return vec![MediaQuery::Pointer(match p.trim() {
            "coarse" => PointerKind::Coarse,
            "fine" => PointerKind::Fine,
            _ => PointerKind::Other,
        })];
    }
    vec![MediaQuery::Raw(query.to_string())]
}

/// `mql.matches` for the structured parts. `viewport_width` is CSS px;
/// `pointer` is the host's primary pointer kind. `Raw` parts cannot be
/// evaluated without a media engine — they report `false` (conservative,
/// matching SSR `getServerSnapshot`).
pub fn evaluate(parts: &[MediaQuery], viewport_width: u32, pointer: PointerKind) -> bool {
    parts.iter().all(|part| match *part {
        MediaQuery::Any => true,
        MediaQuery::MinWidth(px) => viewport_width >= px,
        MediaQuery::MaxWidth(px) => viewport_width <= px,
        MediaQuery::WidthRange { min, max } => viewport_width >= min && viewport_width <= max,
        MediaQuery::Pointer(p) => p == pointer,
        MediaQuery::Raw(_) => false,
    })
}

/* --------------------------- reduced motion ---------------------------- */

/// The OS "reduce motion" accessibility flag — port of
/// `crates/herdr-ui/src/motion.rs::os_reduced_motion`. `false` on
/// platforms without a queryable setting.
#[cfg(target_os = "macos")]
// `sel_impl!` (pulled in by `msg_send!`) emits a `cargo-clippy` cfg the
// workspace does not declare — the warning is macro-internal.
#[allow(unexpected_cfgs)]
pub fn os_reduced_motion() -> bool {
    use objc::msg_send;
    use objc::runtime::{Class, Object};
    use objc::sel;
    use objc::sel_impl;
    let Some(cls) = Class::get("NSWorkspace") else {
        return false;
    };
    let ws: *mut Object = unsafe { msg_send![cls, sharedWorkspace] };
    if ws.is_null() {
        return false;
    }
    // `-[NSWorkspace accessibilityDisplayShouldReduceMotion]` — the
    // AppKit-side source of `prefers-reduced-motion: reduce`.
    unsafe { msg_send![ws, accessibilityDisplayShouldReduceMotion] }
}

/// `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)` — nonzero means
/// window animation is enabled, so reduced motion is its absence.
#[cfg(target_os = "windows")]
pub fn os_reduced_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
    };
    let mut animation_enabled = 0i32;
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            &mut animation_enabled as *mut i32 as *mut core::ffi::c_void,
            0,
        )
    };
    ok != 0 && animation_enabled == 0
}

/// Platforms without a queryable setting report no reduced motion.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn os_reduced_motion() -> bool {
    false
}

/* ------------------------ visible animation gate ---------------------- */

/// `updateAnimation`'s `running` computation in visibleAnimation.ts:
/// the animation runs only while the element intersects, the document
/// is visible and the OS does not request reduced motion.
pub fn animation_running(intersecting: bool, document_visible: bool, reduced_motion: bool) -> bool {
    intersecting && document_visible && !reduced_motion
}

/* ------------------------- sidebar list motion ------------------------ */

/// `FALLBACK_TIMING` — used when the `--motion-*` tokens do not resolve.
pub const FALLBACK_MOTION_DURATION_MS: f64 = 150.0;
pub const FALLBACK_MOTION_EASING: &str = "ease-out";

/// `rowTravel` — entering/exiting rows travel at most 40px.
pub fn row_travel(height: f32) -> f32 {
    height.min(40.0)
}

/// `MAX_FADED_ROWS_PER_UPDATE` — larger deltas skip fade clones.
pub const MAX_FADED_ROWS_PER_UPDATE: usize = 40;

/// Resolved `--motion-duration-fast` / `--motion-ease-standard` —
/// `motionTiming` in sidebarListMotion.ts. `token_duration_ms` /
/// `token_easing` are the host's resolved custom-property values
/// (`None`/empty reproduces the fallback arm).
#[derive(Debug, Clone, PartialEq)]
pub struct SidebarMotionTiming {
    pub duration_ms: f64,
    pub easing: String,
}

pub fn motion_timing(token_duration_ms: Option<f64>, token_easing: Option<&str>) -> SidebarMotionTiming {
    SidebarMotionTiming {
        duration_ms: token_duration_ms
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(FALLBACK_MOTION_DURATION_MS),
        easing: token_easing
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .unwrap_or(FALLBACK_MOTION_EASING)
            .to_string(),
    }
}

/* --------------------------- live announcements ----------------------- */

/// `accessibility.ts` — alternating atomic live regions let repeated
/// toggles announce. The TS module keeps two DOM regions and clears +
/// rewrites the inactive one; the CPUI host owns the accesskit nodes,
/// so this type models only the message selection + deferred-first-
/// write state machine.
#[derive(Debug, Default)]
pub struct SidebarAnnouncer {
    latest_open: Option<bool>,
    /// `firstWritePending` — the 100ms delay before the first write so
    /// the freshly-inserted live region is observed by screen readers.
    first_write_pending: bool,
}

impl SidebarAnnouncer {
    pub fn new() -> Self {
        Self::default()
    }

    /// `announceSidebarVisibility(open)` — records the latest state and
    /// either returns the announcement to emit now or marks the write
    /// pending (first call only, when the live-region container is
    /// created; the host flushes after ~100ms). Returns `Some(message)`
    /// when a write should happen this call.
    pub fn announce(&mut self, open: bool) -> Option<&'static str> {
        let created = self.latest_open.is_none();
        self.latest_open = Some(open);
        if created {
            // `created` arm: defer the write so the region exists before
            // text lands; toggles meanwhile only update `latestOpen`.
            self.first_write_pending = true;
            return None;
        }
        if self.first_write_pending {
            return None;
        }
        self.next_write()
    }

    /// Host timer fired (~100ms after region creation): flush the
    /// pending state as one announcement.
    pub fn flush_pending(&mut self) -> Option<&'static str> {
        if !self.first_write_pending {
            return None;
        }
        self.first_write_pending = false;
        // The TS `write` announces `latestOpen`, coalescing every
        // toggle that arrived during the delay.
        self.next_write()
    }

    fn next_write(&mut self) -> Option<&'static str> {
        let open = self.latest_open?;
        Some(if open { "Sidebar shown" } else { "Sidebar hidden" })
    }

    /// Test/diagnostic: whether the first write is still deferred.
    pub fn first_write_pending(&self) -> bool {
        self.first_write_pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breakpoints_match_ts_table() {
        assert_eq!(breakpoint_px("sm"), Some(640));
        assert_eq!(breakpoint_px("md"), Some(768));
        assert_eq!(breakpoint_px("lg"), Some(1024));
        assert_eq!(breakpoint_px("xl"), Some(1280));
        assert_eq!(breakpoint_px("2xl"), Some(1536));
        assert_eq!(breakpoint_px("nope"), None);
    }

    #[test]
    fn named_queries_parse_and_evaluate() {
        // "md" -> min-width 768
        let q = parse_query("md");
        assert_eq!(q, vec![MediaQuery::MinWidth(768)]);
        assert!(evaluate(&q, 1024, PointerKind::Fine));
        assert!(!evaluate(&q, 767, PointerKind::Fine));

        // "max-md" -> max-width 767
        let q = parse_query("max-md");
        assert_eq!(q, vec![MediaQuery::MaxWidth(767)]);
        assert!(evaluate(&q, 767, PointerKind::Fine));
        assert!(!evaluate(&q, 768, PointerKind::Fine));

        // "md:max-lg" -> 768..1023
        let q = parse_query("md:max-lg");
        assert_eq!(
            q,
            vec![MediaQuery::MinWidth(768), MediaQuery::MaxWidth(1023)]
        );
        assert!(evaluate(&q, 800, PointerKind::Fine));
        assert!(!evaluate(&q, 1024, PointerKind::Fine));
        assert!(!evaluate(&q, 767, PointerKind::Fine));
    }

    #[test]
    fn paren_longhands_parse() {
        assert_eq!(
            parse_query("(min-width: 640px)"),
            vec![MediaQuery::MinWidth(640)]
        );
        assert_eq!(
            parse_query("(max-width: 1023px)"),
            vec![MediaQuery::MaxWidth(1023)]
        );
        assert_eq!(
            parse_query("(pointer: coarse)"),
            vec![MediaQuery::Pointer(PointerKind::Coarse)]
        );
        assert_eq!(
            parse_query("(hover: hover)"),
            vec![MediaQuery::Raw("(hover: hover)".to_string())]
        );
    }

    #[test]
    fn pointer_and_raw_evaluate() {
        let q = parse_query("(pointer: coarse)");
        assert!(evaluate(&q, 500, PointerKind::Coarse));
        assert!(!evaluate(&q, 500, PointerKind::Fine));
        // Raw parts are unevaluable -> false (SSR parity).
        assert!(!evaluate(&parse_query("(hover: hover)"), 500, PointerKind::Fine));
    }

    #[test]
    fn object_input_ands_parts() {
        let q = parse_input(&MediaQueryInput {
            min: Some(768),
            max: Some(1024),
            pointer: Some(PointerKind::Fine),
        });
        assert_eq!(
            q,
            vec![
                MediaQuery::MinWidth(768),
                MediaQuery::MaxWidth(1023),
                MediaQuery::Pointer(PointerKind::Fine)
            ]
        );
        assert!(evaluate(&q, 800, PointerKind::Fine));
        assert!(!evaluate(&q, 800, PointerKind::Coarse));
        assert!(!evaluate(&q, 1024, PointerKind::Fine));

        assert_eq!(parse_input(&MediaQueryInput::default()), vec![MediaQuery::Any]);
    }

    #[test]
    fn unknown_segment_falls_back_to_raw() {
        assert_eq!(
            parse_query("bogus"),
            vec![MediaQuery::Raw("bogus".to_string())]
        );
    }

    #[test]
    fn animation_gate_matches_ts() {
        assert!(animation_running(true, true, false));
        assert!(!animation_running(false, true, false));
        assert!(!animation_running(true, false, false));
        assert!(!animation_running(true, true, true));
    }

    #[test]
    fn motion_timing_fallbacks() {
        assert_eq!(
            motion_timing(None, None),
            SidebarMotionTiming {
                duration_ms: 150.0,
                easing: "ease-out".to_string()
            }
        );
        assert_eq!(
            motion_timing(Some(0.0), Some("  ")),
            SidebarMotionTiming {
                duration_ms: 150.0,
                easing: "ease-out".to_string()
            }
        );
        assert_eq!(
            motion_timing(Some(200.0), Some("cubic-bezier(0.4,0,0.2,1)")),
            SidebarMotionTiming {
                duration_ms: 200.0,
                easing: "cubic-bezier(0.4,0,0.2,1)".to_string()
            }
        );
        assert_eq!(row_travel(60.0), 40.0);
        assert_eq!(row_travel(24.0), 24.0);
        assert_eq!(MAX_FADED_ROWS_PER_UPDATE, 40);
    }

    #[test]
    fn announcer_coalesces_and_defers_first_write() {
        let mut a = SidebarAnnouncer::new();
        // First call defers (live region just inserted); state is kept.
        assert_eq!(a.announce(true), None);
        assert!(a.first_write_pending());
        // Toggles during the delay only update the announced state.
        assert_eq!(a.announce(false), None);
        assert_eq!(a.flush_pending(), Some("Sidebar hidden"));
        // Subsequent toggles write immediately, alternating regions.
        assert_eq!(a.announce(true), Some("Sidebar shown"));
        assert_eq!(a.announce(false), Some("Sidebar hidden"));
        assert_eq!(a.flush_pending(), None);
    }
}

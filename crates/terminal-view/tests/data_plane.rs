//! Product-path memory-bound evidence (issue #688): the C3/C4 data
//! plane behind [`TerminalSurface`] — the same object the GPUI
//! `TerminalView` mounts per pane — exercised end to end:
//!
//! - `HistoryPageStore`'s `HISTORY_PAGE_STORE_BUDGET_BYTES` (8 MiB) LRU
//!   holds no matter how many pages are inserted through
//!   `insert_history_page`;
//! - `dispose` releases the viewport client AND the page store (the
//!   plane previously outlived `dispose` until the last `Rc` did);
//! - attach-byte bursts coalesce `ScheduleFrame` host actions so
//!   `pending_actions` cannot grow one entry per `write` between
//!   renders.

use terminal_core::SessionOptions;
use terminal_render::history::{
    HistoryAnchor, HistoryReadFormat, TerminalHistoryPage, HISTORY_PAGE_STORE_BUDGET_BYTES,
};
use terminal_view::{HostAction, SurfaceConfig, TerminalSurface, TextMetrics};

/// Deterministic metrics stub — the data-plane paths under test never
/// reach text shaping.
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
    TerminalSurface::new(
        SessionOptions::default(),
        StubMetrics,
        SurfaceConfig::default(),
    )
    .expect("surface init")
}

/// One absolute-anchored page; `row_bytes`/`rows` size the byte cost.
/// `terminal_id` matches `SurfaceConfig::default()` ("terminal").
fn page(anchor_line: u64, row_bytes: usize, rows: usize) -> TerminalHistoryPage {
    TerminalHistoryPage {
        terminal_id: "terminal".into(),
        content_revision: 1,
        anchor: HistoryAnchor::AbsoluteLine { line: anchor_line },
        rows: vec![vec![b'x'; row_bytes]; rows],
        has_more_above: true,
        has_more_below: true,
        next_anchor: HistoryAnchor::AbsoluteLine {
            line: anchor_line + rows as u64,
        },
    }
}

#[test]
fn history_page_store_byte_bound_holds_on_product_path() {
    let mut s = surface();
    assert!(s.attach_viewport_client(1));

    // ~1 MiB per page × 32 ≈ 33 MiB of inserts — far past the 8 MiB
    // store budget. Every insert must be stored-or-evicted; the store
    // can never exceed its byte bound.
    let mut line = 0u64;
    for _ in 0..32 {
        assert!(s.insert_history_page(
            page(line, 2048, 500),
            HistoryReadFormat::Ansi
        ));
        line += 500;
    }
    let store = s.page_store().expect("store lives while a client is attached");
    assert!(
        store.used_bytes() <= HISTORY_PAGE_STORE_BUDGET_BYTES,
        "store exceeded its byte bound: {} > {}",
        store.used_bytes(),
        HISTORY_PAGE_STORE_BUDGET_BYTES
    );
    assert!(
        store.bytes_evicted > 0,
        "expected LRU eviction under the insert storm"
    );
}

#[test]
fn oversize_history_page_is_rejected_without_evicting() {
    let mut s = surface();
    s.attach_viewport_client(1);
    assert!(s.insert_history_page(page(0, 128, 10), HistoryReadFormat::Text));
    let resident = s.page_store().unwrap().used_bytes();

    // A single page bigger than the whole budget must be refused, not
    // allowed to flush the residents.
    assert!(!s.insert_history_page(
        page(100, 1 << 20, 16),
        HistoryReadFormat::Text
    ));
    assert_eq!(s.page_store().unwrap().used_bytes(), resident);
}

#[test]
fn dispose_releases_viewport_client_and_page_store() {
    let mut s = surface();
    s.attach_viewport_client(7);
    assert!(s.page_store().is_some());
    s.insert_history_page(page(0, 128, 10), HistoryReadFormat::Text);

    s.dispose().expect("dispose");
    // The plane is disposed with the surface: no store survives, and a
    // re-attach is refused (disposed planes never come back).
    assert!(s.page_store().is_none());
    assert!(!s.attach_viewport_client(9));
}

#[test]
fn detach_viewport_client_drops_the_page_store() {
    let mut s = surface();
    s.attach_viewport_client(3);
    s.insert_history_page(page(0, 128, 10), HistoryReadFormat::Text);
    assert!(s.page_store().is_some());

    // §C5.5: last-client detach drops the store — no consumers, no
    // retention.
    s.detach_viewport_client();
    assert!(s.page_store().is_none());
}

#[test]
fn schedule_frame_actions_coalesce_between_renders() {
    let mut s = surface();
    // An attach burst: each `write` queues a repaint request; without
    // coalescing `pending_actions` grows one `ScheduleFrame` per write
    // until the next render drains it (issue #688).
    for _ in 0..16 {
        s.write(b"burst").expect("write");
    }
    let (actions, _requests) = s.take_host_output();
    let schedules = actions
        .iter()
        .filter(|a| matches!(a, HostAction::ScheduleFrame))
        .count();
    assert!(
        schedules <= 1,
        "expected at most one pending ScheduleFrame, got {schedules}"
    );
}

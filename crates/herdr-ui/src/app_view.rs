//! `AppView` — the product GPUI root view (issue #618).
//!
//! Renders the T3 app shell (`docs/design/app-shell.md`,
//! `docs/migration/ui-inventory.md`) from a [`ShellModel`]:
//!
//! ```text
//! ┌──────────────┬──────────────────────────────────────────┐
//! │ Sidebar      │ topbar (52px): breadcrumb + chrome       │
//! │  header      ├──────────────────────────────────────────┤
//! │  machine     │ tab strip                               │
//! │   groups     ├──────────────────────────────────────────┤
//! │   workspace  │ pane canvas (absolute frame fractions)  │
//! │    rows      │                                          │
//! │  footer      │                                          │
//! └──────────────┴──────────────────────────────────────────┘
//! ```
//!
//! Everything visual comes from `ui-kit` tokens + primitives
//! (`design-system@1`): palette roles, `Button`/`Badge`/`Separator`.
//! No ad-hoc colors — the only literals are layout metrics (widths,
//! heights, gaps) which the contract does not pin as tokens.
//!
//! Conformance hooks: `debug_selector`s mirror the ui-test-host
//! vocabulary (`nav.*`, `workspace.item.*`, `tab.item.*`,
//! `canvas.pane.*`) so the same selector-driven assertions can target
//! the product host later.
//!
//! Headless-testable: [`AppView::with_model`] mounts a view over a
//! caller-supplied [`ShellModel`] with no bridge; `tests/` mounts it
//! under `TestAppContext` like `ui-test-host` does.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, px, Context, FocusHandle, KeyDownEvent, Render, ScrollHandle, SharedString, Subscription,
    Window, WindowAppearance,
};
use herdr_bridge::egress::ScrollInfo;
use protocol_codec::{MachineInfo, SessionSnapshot};
use state_projections::{build_goto_rows, filter_goto_rows, GotoRow};
use terminal_render::memory_host::MemoryHost;
use terminal_surface::HostScrollInfo;
use terminal_view::TerminalView;
use ui_kit::{
    primitives::{Badge, BadgeVariant, Button, ButtonSize, ButtonVariant, Input, Kbd, Separator},
    tokens::{self, Palette},
};

use crate::bridge_host::{BridgeHost, TerminalInbound};
use crate::model::{
    build_shell_model, status_label, status_tone, CanvasPane, PaneTerminalState, ShellModel,
    StatusTone,
};
use crate::palette::{self, AppearanceMode, PaletteAction, PaletteCommand};
use crate::pane_terminal::{
    create_terminal_view, pane_client_id, surface_colors, PaneIo, PaneLink, PaneTerminal,
};
use crate::shortcuts::{self, Mods};

/* ------------------------------ data source ---------------------------- */

/// Fixture/inline data for tests and `--fixture`-style mounts — the
/// same fields `BridgeHost` exposes, minus the transport.
#[derive(Default)]
pub struct FixtureData {
    pub machines: Vec<MachineInfo>,
    pub snapshots: HashMap<String, SessionSnapshot>,
    pub capabilities: HashMap<String, Vec<String>>,
    pub machine_errors: HashMap<String, String>,
    /// machine → pane → `terminal_closed` reason (issue #644).
    pub closed_panes: HashMap<String, HashMap<String, String>>,
}

/// Where shell data comes from.
pub enum DataSource {
    /// Live `SessionHub` against the local herdr socket.
    Live(BridgeHost),
    /// Static/fixture data (tests, screenshots).
    Fixture(FixtureData),
}

/* --------------------------------- view -------------------------------- */

pub struct AppView {
    data: DataSource,
    model: ShellModel,
    sidebar_open: bool,
    selected_machine: String,
    selected_workspace: Option<String>,
    sidebar_scroll: ScrollHandle,
    _appearance_sub: Option<Subscription>,
    /// Mounted pane terminals, keyed `"{machine}:{pane_id}"` (issue
    /// #641): one [`TerminalView`] entity + attach egress per visible
    /// canvas pane. Entries are created/destroyed by
    /// [`AppView::sync_terminals`] each render — panes that leave the
    /// canvas (close, workspace switch, summary downgrade) detach.
    terminals: HashMap<String, PaneTerminal>,
    /// Frame ledgers of detached terminals — kept so tests/diagnostics
    /// can still assert the trailing `unsubscribe_terminal` after a
    /// pane leaves the canvas (issue #641).
    detached_outboxes: HashMap<String, Arc<Mutex<Vec<serde_json::Value>>>>,
    /// Terminal memory budget host — surfaces register
    /// probes/shedders; `tick` runs on the bridge-poll cadence
    /// (MEMORY_WATCH_INTERVAL_MS = 30 s inside `MemoryHost`).
    memory_host: Option<MemoryHost>,
    /// Last memory-host tick — the 30 s watchdog interval.
    last_memory_tick: Instant,
    /// Panes the user asked to take over (`attached client` closes,
    /// issue #644) — keyed like `terminals`; consumed by
    /// [`PaneLink::takeover`] on the next mount and cleared on detach,
    /// matching the TS `takeover` state living and dying with the
    /// `PaneTerminal` component.
    takeovers: HashSet<String>,
    /// Focus handles: root receives the global shortcut chords; each
    /// overlay owns a handle while open so its keys never reach the
    /// shell handler (the overlays are DOM-focus analogues — the
    /// `isEditableTarget` guard in TS is structural here).
    root_focus: FocusHandle,
    palette_focus: FocusHandle,
    goto_focus: FocusHandle,
    /// Command palette state (`CommandMenu.tsx`): open flag + live
    /// query. Query resets on every open — the TS palette stays
    /// mounted and clears stale text (issue #417).
    palette_open: bool,
    palette_query: String,
    palette_index: usize,
    /// Go-to picker state (`GotoDialog.tsx`): query persists across
    /// close/reopen exactly like the always-mounted TS dialog.
    goto_open: bool,
    goto_query: String,
    goto_index: usize,
    /// In-memory appearance override (`setAppearanceMode`); `System`
    /// follows `window.appearance()`. Persistence is B7 — see
    /// `palette::AppearanceMode`.
    appearance: AppearanceMode,
    /// Set once the root focus handle has been claimed.
    root_focused: bool,
}

/// Sidebar geometry — T3's sidebar is resizable; the scaffold uses the
/// contract's default width until the rail/resize ticket lands.
const SIDEBAR_WIDTH: f32 = 260.0;
const TOPBAR_HEIGHT: f32 = 52.0;
const TABSTRIP_HEIGHT: f32 = 36.0;
/// Bridge poll cadence — snapshot pushes are event-driven, this only
/// bounds how fast the UI notices channel deliveries.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

impl AppView {
    /// Live product entry: connect the local herdr session and poll it
    /// on the UI executor. Called inside `cx.new` (see `lib::run` /
    /// `TestAppContext::add_window_view`).
    pub fn live(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::bare(DataSource::Live(BridgeHost::start()), cx);
        view.spawn_poll(cx);
        view
    }

    /// Mount over caller-supplied data — headless tests and fixtures.
    /// `window`/`cx` are accepted for signature parity with `live`.
    pub fn with_model(_window: &mut Window, cx: &mut Context<Self>, data: FixtureData) -> Self {
        Self::bare(DataSource::Fixture(data), cx)
    }

    fn bare(data: DataSource, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            data,
            model: ShellModel::default(),
            sidebar_open: true,
            selected_machine: "local".to_string(),
            selected_workspace: None,
            sidebar_scroll: ScrollHandle::new(),
            _appearance_sub: None,
            terminals: HashMap::new(),
            detached_outboxes: HashMap::new(),
            memory_host: MemoryHost::for_platform(),
            last_memory_tick: Instant::now(),
            takeovers: HashSet::new(),
            root_focus: cx.focus_handle(),
            palette_focus: cx.focus_handle(),
            goto_focus: cx.focus_handle(),
            palette_open: false,
            palette_query: String::new(),
            palette_index: 0,
            goto_open: false,
            goto_query: String::new(),
            goto_index: 0,
            appearance: AppearanceMode::System,
            root_focused: false,
        };
        view.rebuild_model();
        view
    }

    /// Claim the root focus handle once so the global shortcut chords
    /// have a dispatch target (the DOM `window` keydown listeners in
    /// TS have no focus requirement).
    fn ensure_root_focus(&mut self, window: &mut Window) {
        if self.root_focused {
            return;
        }
        self.root_focused = true;
        let fh = self.root_focus.clone();
        window.focus(&fh);
    }

    /// Register the OS-appearance observer once (first render has the
    /// `Window`); palette follows system light/dark from then on.
    fn ensure_appearance_observer(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self._appearance_sub.is_some() {
            return;
        }
        let entity = cx.entity().clone();
        self._appearance_sub = Some(window.observe_window_appearance(move |_window, cx| {
            let _ = entity.update(cx, |_view, cx| cx.notify());
        }));
    }

    fn spawn_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let alive = this
                    .update(cx, |view, cx| {
                        if view.poll_bridge() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            },
        )
        .detach();
    }

    /// Current shell model — read-only accessor for tests/diagnostics.
    pub fn shell_model(&self) -> &ShellModel {
        &self.model
    }

    /* -------- overlay state accessors (tests/diagnostics, #645) ------- */

    /// Whether the command palette overlay is open.
    pub fn palette_open(&self) -> bool {
        self.palette_open
    }

    /// Whether the go-to picker overlay is open.
    pub fn goto_open(&self) -> bool {
        self.goto_open
    }

    /// Live palette query text.
    pub fn palette_query(&self) -> &str {
        &self.palette_query
    }

    /// Live go-to query text.
    pub fn goto_query(&self) -> &str {
        &self.goto_query
    }

    /// Effective appearance override.
    pub fn appearance(&self) -> AppearanceMode {
        self.appearance
    }

    /// Ids of the currently visible palette rows (post-filter, in
    /// display order) — `debug_bounds` accumulates stale entries across
    /// frames in gpui's test support, so row *absence* is asserted
    /// through this list instead.
    pub fn palette_row_ids(&self) -> Vec<String> {
        self.palette_filtered()
            .iter()
            .map(|a| a.id.clone())
            .collect()
    }

    /// Ids of the currently visible go-to rows (post-filter).
    pub fn goto_row_ids(&self) -> Vec<String> {
        self.goto_rows().iter().map(|r| r.id.clone()).collect()
    }

    /// Drain the bridge once; rebuild the model when frames landed.
    /// Terminal-direction frames (attach data, mouse capture, scroll
    /// reports, closes) are routed to the mounted surfaces here —
    /// issue #641.
    fn poll_bridge(&mut self) -> bool {
        let (changed, inbound) = {
            let DataSource::Live(bridge) = &mut self.data else {
                return false;
            };
            let changed = bridge.poll();
            let inbound = bridge.drain_terminal_inbound();
            (changed, inbound)
        };
        if changed {
            self.rebuild_model();
        }
        if !inbound.is_empty() {
            self.apply_terminal_inbound(inbound);
        }
        // Engine query replies + egress promotion/flush run on the poll
        // cadence so they are not gated on unrelated frame traffic.
        let io_changed = self.sync_terminal_io();
        // MemoryHost watchdog — 30 s cadence (its own interval constant).
        if self
            .last_memory_tick
            .elapsed()
            .as_millis()
            .try_into()
            .map(|ms: u64| ms >= 30_000)
            .unwrap_or(true)
        {
            self.last_memory_tick = Instant::now();
            if let Some(host) = &mut self.memory_host {
                host.tick(self.last_memory_tick.elapsed().as_millis() as u64);
            }
        }
        changed || io_changed
    }

    /// Route drained [`TerminalInbound`] frames to the mounted pane
    /// surfaces. Unknown panes (not yet mounted, or already detached)
    /// drop their frames — the next `terminal_data` after mount carries
    /// a full repaint anyway (the surface repaints whole frames).
    fn apply_terminal_inbound(&mut self, inbound: Vec<TerminalInbound>) {
        for frame in inbound {
            match frame {
                TerminalInbound::Data {
                    machine,
                    pane_id,
                    bytes,
                } => {
                    let key = terminal_key(&machine, &pane_id);
                    if let Some(t) = self.terminals.get(&key) {
                        let _ = t.surface.borrow_mut().write(&bytes);
                    }
                }
                TerminalInbound::MouseCapture {
                    machine,
                    pane_id,
                    enabled,
                } => {
                    let key = terminal_key(&machine, &pane_id);
                    if let Some(t) = self.terminals.get(&key) {
                        let _ = t.surface.borrow_mut().set_mouse_capture(Some(enabled));
                    }
                }
                TerminalInbound::ScrollChanged {
                    machine,
                    pane_id,
                    offset,
                    max,
                    viewport_rows,
                } => {
                    let key = terminal_key(&machine, &pane_id);
                    if let Some(t) = self.terminals.get(&key) {
                        t.io.borrow_mut().scroll = ScrollInfo { offset, max };
                        // viewport_rows <= 0 means "unknown" — the TS
                        // host skips hostScrollChanged rather than
                        // feeding a guess that would drop selection.
                        if viewport_rows > 0 {
                            let _ = t.surface.borrow_mut().host_scroll_changed(
                                HostScrollInfo {
                                    offset_from_bottom: offset,
                                    max_offset_from_bottom: max,
                                    viewport_rows: viewport_rows as i64,
                                },
                            );
                        }
                    }
                }
                TerminalInbound::Closed { .. } => {
                    // The model's `closed_panes` already badges the
                    // pane; `sync_terminals` detaches it on the next
                    // pass (closed panes leave the eligible set).
                }
            }
        }
    }

    /// Per-tick terminal IO housekeeping: drain engine query replies
    /// into the egress `reply` path, detect writable→observe demotion
    /// (discard the queue — issue #584), and flush buffered ops once
    /// the slot is writable. Returns true when replies were drained so
    /// the caller repaints.
    fn sync_terminal_io(&mut self) -> bool {
        let mut drained = false;
        for t in self.terminals.values() {
            // Engine replies queued by the `on_reply` callback.
            loop {
                let next = t.replies.lock().unwrap().pop_front();
                let Some(bytes) = next else { break };
                drained = true;
                let data = bytes.clone();
                let len = data.len();
                let link = t.link.clone();
                t.io.borrow_mut()
                    .egress
                    .reply(move || link.terminal_input(&data), len);
            }
            // Demotion: writable→observe discards buffered ops so a
            // stale keystroke never flushes onto a later promotion.
            let writable = t.link.writable();
            {
                let mut io = t.io.borrow_mut();
                if io.last_writable && !writable {
                    io.egress.discard();
                }
                io.last_writable = writable;
            }
            t.io.borrow_mut().egress.flush();
        }
        drained
    }

    /// Mount/detach/subscribe pane terminals to match the current
    /// canvas — called from `render` (entity creation needs `cx`).
    ///
    /// Eligible panes: `AttachPending` with a `terminal_id`, not
    /// closed, on a full-detail (non-summary) machine. Everything else
    /// detaches: pane close, workspace switch, `machine_select` summary
    /// downgrade, or a pane that never had a terminal.
    fn sync_terminals(&mut self, p: &Palette, cx: &mut Context<Self>) {
        // Desired set for this render.
        let mut desired: HashMap<String, (String, String, String)> = HashMap::new();
        // (key -> (machine, pane_id, terminal_id))
        if let Some(content) = &self.model.content {
            let machine = content.machine.clone();
            let summary = match &self.data {
                DataSource::Live(b) => b.is_summary(&machine),
                DataSource::Fixture(_) => false,
            };
            if !summary {
                for pane in &content.canvas {
                    if pane.terminal_state == PaneTerminalState::AttachPending && !pane.closed {
                        if let Some(tid) = &pane.terminal_id {
                            desired.insert(
                                terminal_key(&machine, &pane.pane_id),
                                (machine.clone(), pane.pane_id.clone(), tid.clone()),
                            );
                        }
                    }
                }
            }
        }

        // TS parity (issue #644): `closedReason` lives and dies with
        // the mounted `PaneTerminal` — a pane that leaves the canvas
        // (workspace/tab switch, pane close, machine change, summary
        // downgrade) loses its closed mark, so returning to it mounts
        // fresh and resubscribes. Marks for panes still on the canvas
        // stay (they drive the closed badge + takeover affordance).
        let visible: HashSet<String> = self
            .model
            .content
            .as_ref()
            .map(|c| {
                c.canvas
                    .iter()
                    .map(|p| terminal_key(&c.machine, &p.pane_id))
                    .collect()
            })
            .unwrap_or_default();
        self.prune_closed_marks(&visible);

        // Keys whose pane is closed *in the current canvas* — a detach
        // of one of these is close-caused and must NOT clear the mark
        // (that would resubscribe-loop an `attached client` refusal).
        // Every other detach means the pane left the canvas (workspace
        // switch, pane close, summary downgrade): the TS equivalent is
        // a component unmount, which destroys `closedReason` — so the
        // mark clears and a later return mounts fresh and resubscribes
        // (issue #644).
        let closed_keys: HashSet<String> = self
            .model
            .content
            .as_ref()
            .map(|c| {
                c.canvas
                    .iter()
                    .filter(|p| p.closed)
                    .map(|p| terminal_key(&c.machine, &p.pane_id))
                    .collect()
            })
            .unwrap_or_default();

        // Detach: keys no longer desired (pane closed, workspace switch,
        // summary downgrade, no-terminal pane).
        let stale: Vec<String> = self
            .terminals
            .keys()
            .filter(|k| !desired.contains_key(*k))
            .cloned()
            .collect();
        for key in stale {
            if let Some(t) = self.terminals.remove(&key) {
                if t.io.borrow().subscribed {
                    t.link.unsubscribe_terminal();
                }
                let _ = t.surface.borrow_mut().dispose();
                self.detached_outboxes.insert(key.clone(), t.outbox);
                // TS parity: unmount resets `takeover`/`closedReason`.
                self.takeovers.remove(&key);
                if !closed_keys.contains(&key) {
                    self.clear_closed_mark(&t.link.machine, &t.link.pane_id);
                }
            }
        }

        // Mount missing + (re)subscribe.
        for (key, (machine, pane_id, terminal_id)) in desired {
            if !self.terminals.contains_key(&key) {
                // A remount starts a fresh ledger — drop the detached
                // one's so `terminal_frames` reads the live attach.
                self.detached_outboxes.remove(&key);
                self.mount_terminal(&key, &machine, &pane_id, &terminal_id, p, cx);
            }
            // Subscribe once at mount — the surface's first measure
            // emits `on_resize`, which corrects cols/rows with a
            // `terminal_resize` frame (subscribe carries the 80x24
            // default until then). Waiting for `io.grid` would stall:
            // the measure happens during paint, after this render.
            let should_sub = {
                let t = self.terminals.get(&key).unwrap();
                !t.io.borrow().subscribed
            };
            if should_sub {
                let t = self.terminals.get(&key).unwrap();
                let (cols, rows) = t.io.borrow().grid.unwrap_or((80, 24));
                let writable = t.link.is_operator();
                t.link.subscribe_terminal(cols, rows, writable);
                {
                    let mut io = t.io.borrow_mut();
                    io.subscribed = true;
                    io.last_writable = writable;
                }
                t.io.borrow_mut().egress.flush();
            }
        }

        // Theme re-push (issue #644): the OS-appearance observer only
        // notifies — this pass diffs the resolved palette against each
        // mounted surface's last colors and pushes `set_colors` on
        // change, like the TS `onTerminalThemeChange` → `applyTheme`.
        self.sync_terminal_colors(p);
    }

    /// Push the current palette's [`SurfaceColors`] into every mounted
    /// terminal whose colors differ — scrollback and attach state are
    /// untouched (the TS `applyTheme` path). Called from
    /// [`AppView::sync_terminals`] each render; public so tests and
    /// diagnostic hosts can drive a palette change directly (the
    /// headless `TestAppContext` cannot flip `window.appearance()`).
    pub fn sync_terminal_colors(&mut self, p: &Palette) {
        let colors = surface_colors(p);
        for t in self.terminals.values_mut() {
            if t.colors == colors {
                continue;
            }
            if t.surface.borrow_mut().set_colors(colors.clone()).is_ok() {
                t.colors = colors.clone();
            }
        }
    }

    /// Drop `terminal_closed` marks for panes not in `visible` — see
    /// the call site in [`AppView::sync_terminals`] for the TS
    /// `closedReason`-per-mount rationale (issue #644).
    fn prune_closed_marks(&mut self, visible: &HashSet<String>) {
        let closed = match &mut self.data {
            DataSource::Live(b) => &mut b.closed_panes,
            DataSource::Fixture(f) => &mut f.closed_panes,
        };
        closed.retain(|machine, panes| {
            panes.retain(|pane_id, _| visible.contains(&format!("{machine}:{pane_id}")));
            !panes.is_empty()
        });
    }

    /// Clear a pane's `terminal_closed` mark in whichever data source
    /// is mounted — live goes through `BridgeHost`, fixtures mutate
    /// their `FixtureData` directly.
    fn clear_closed_mark(&mut self, machine: &str, pane_id: &str) {
        match &mut self.data {
            DataSource::Live(b) => b.clear_closed(machine, pane_id),
            DataSource::Fixture(f) => {
                if let Some(panes) = f.closed_panes.get_mut(machine) {
                    panes.remove(pane_id);
                    if panes.is_empty() {
                        f.closed_panes.remove(machine);
                    }
                }
            }
        }
    }

    /// "Take over terminal" (issue #644): the TS banner's takeover
    /// button — offered only for `attached client` closes. Clears the
    /// closed mark and arms `subscribe_terminal`'s takeover flag on the
    /// remount that follows.
    fn take_over_terminal(&mut self, machine: String, pane_id: String, cx: &mut Context<Self>) {
        self.takeovers.insert(terminal_key(&machine, &pane_id));
        self.clear_closed_mark(&machine, &pane_id);
        self.rebuild_model();
        cx.notify();
    }

    /// Create the [`TerminalView`] entity + bridge wiring for one pane.
    fn mount_terminal(
        &mut self,
        key: &str,
        machine: &str,
        pane_id: &str,
        terminal_id: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) {
        let (hub, scroll) = match &self.data {
            DataSource::Live(b) => {
                let (offset, max) = b.pane_scroll(machine, pane_id).unwrap_or((0, 0));
                (Some(b.hub()), ScrollInfo { offset, max })
            }
            DataSource::Fixture(_) => (None, ScrollInfo { offset: 0, max: 0 }),
        };
        let outbox = Arc::new(Mutex::new(Vec::new()));
        let mut link = match &hub {
            Some(h) => PaneLink::new(
                machine.to_string(),
                pane_id.to_string(),
                Some(h.clone()),
                Arc::clone(&outbox),
            ),
            None => PaneLink::new_fixture(
                machine.to_string(),
                pane_id.to_string(),
                Arc::clone(&outbox),
            ),
        };
        // Armed by a prior "Take over" click (issue #644) — the
        // subscribe below carries `takeover: true` like the TS
        // `takeover` state. Consumed on mount so a later detach →
        // remount cycle cannot silently re-arm it.
        link.takeover = self.takeovers.remove(key);
        let io = Rc::new(RefCell::new(PaneIo::new(&link, scroll)));
        io.borrow_mut().last_writable = link.writable();
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let view = create_terminal_view(terminal_id, p, &io, &link, &replies, cx);
        let surface = view.read(cx).surface();
        {
            let mut s = surface.borrow_mut();
            let client_id = pane_client_id(pane_id);
            s.attach_viewport_client(client_id);
            let _ = s.sync_content_geometry();
        }
        if let Some(host) = &mut self.memory_host {
            surface.borrow().register_memory(host, key.to_string());
        }
        self.terminals.insert(
            key.to_string(),
            PaneTerminal {
                view,
                surface,
                io,
                link,
                replies,
                outbox,
                colors: surface_colors(p),
            },
        );
    }

    /* ------------------------- test/diagnostic accessors --------------- */

    /// Mounted terminal count (tests/diagnostics).
    pub fn terminal_count(&self) -> usize {
        self.terminals.len()
    }

    /// The diagnostic client-frame ledger for one pane — subscribe,
    /// input, resize, scroll and RPC frames in send order.
    pub fn terminal_frames(&self, machine: &str, pane_id: &str) -> Vec<serde_json::Value> {
        let key = terminal_key(machine, pane_id);
        if let Some(t) = self.terminals.get(&key) {
            return t.frames();
        }
        self.detached_outboxes
            .get(&key)
            .map(|outbox| outbox.lock().unwrap().clone())
            .unwrap_or_default()
    }

    /// Attach-bound ops buffered in the pane's egress (promotion
    /// pending) — tests assert the #584 hold/release contract.
    pub fn terminal_pending_ops(&self, machine: &str, pane_id: &str) -> usize {
        let key = terminal_key(machine, pane_id);
        self.terminals
            .get(&key)
            .map(|t| t.io.borrow().egress.pending_count())
            .unwrap_or(0)
    }

    /// The mounted [`TerminalView`] entity for one pane — tests drive
    /// the surface (paste/key/wheel) through the real handler path.
    pub fn terminal_entity(
        &self,
        machine: &str,
        pane_id: &str,
    ) -> Option<gpui::Entity<TerminalView>> {
        let key = terminal_key(machine, pane_id);
        self.terminals.get(&key).map(|t| t.view.clone())
    }

    /// Live surface metrics for one pane — `(cols, rows, dead,
    /// disposed)` or `None` when unmounted.
    pub fn terminal_surface_state(
        &self,
        machine: &str,
        pane_id: &str,
    ) -> Option<(Option<u32>, Option<u32>, bool, bool)> {
        let key = terminal_key(machine, pane_id);
        let t = self.terminals.get(&key)?;
        let s = t.surface.borrow();
        let m = s.metrics();
        Some((
            m.map(|mm| mm.cols),
            m.map(|mm| mm.rows),
            s.is_dead(),
            s.is_disposed(),
        ))
    }

    /// MemoryHost diagnostics JSON (budget/watchdog state) — `None`
    /// when the platform cannot report RAM.
    pub fn memory_diagnostics_json(&self) -> Option<serde_json::Value> {
        self.memory_host
            .as_ref()
            .and_then(|h| h.diagnostics_json().ok())
    }

    /// The [`SurfaceColors`] last pushed to one pane's surface —
    /// tests assert the palette→surface mapping (issue #644).
    pub fn terminal_colors(
        &self,
        machine: &str,
        pane_id: &str,
    ) -> Option<terminal_surface::SurfaceColors> {
        let key = terminal_key(machine, pane_id);
        self.terminals.get(&key).map(|t| t.colors.clone())
    }

    /// Record a `terminal_closed` for one pane and rebuild — the
    /// test/diagnostic injection path mirroring a real server frame
    /// (live hosts get it through `BridgeHost`'s frame handler).
    /// Returns nothing; the caller notifies.
    pub fn inject_terminal_closed(&mut self, machine: &str, pane_id: &str, reason: &str) {
        match &mut self.data {
            DataSource::Live(b) => b.mark_closed(machine, pane_id, reason),
            DataSource::Fixture(f) => {
                f.closed_panes
                    .entry(machine.to_string())
                    .or_default()
                    .insert(pane_id.to_string(), reason.to_string());
            }
        }
        self.rebuild_model();
    }

    fn rebuild_model(&mut self) {
        let (machines, snapshots, capabilities, errors, closed) = match &self.data {
            DataSource::Live(b) => (
                b.machines.as_slice(),
                &b.snapshots,
                &b.capabilities,
                &b.machine_errors,
                &b.closed_panes,
            ),
            DataSource::Fixture(f) => (
                f.machines.as_slice(),
                &f.snapshots,
                &f.capabilities,
                &f.machine_errors,
                &f.closed_panes,
            ),
        };
        self.model = build_shell_model(
            machines,
            snapshots,
            capabilities,
            errors,
            closed,
            &self.selected_machine,
            self.selected_workspace.as_deref(),
        );
    }

    /// Workspace row click: update selection immediately (the snapshot
    /// refetch confirms), issue `machine_select` + `workspace.focus`
    /// through the bridge when live.
    fn select_workspace(&mut self, machine: String, workspace_id: String, cx: &mut Context<Self>) {
        let prev_machine = std::mem::replace(&mut self.selected_machine, machine.clone());
        self.selected_workspace = Some(workspace_id.clone());
        self.sidebar_open = true;
        if let DataSource::Live(bridge) = &self.data {
            bridge.select_workspace(&machine, &workspace_id, &prev_machine);
        }
        self.rebuild_model();
        cx.notify();
    }

    /// Machine group header click: `machine_select` only — content shows
    /// that machine's herdr-focused workspace until the user picks one.
    fn select_machine(&mut self, machine: String, cx: &mut Context<Self>) {
        if machine == self.selected_machine {
            return;
        }
        if let DataSource::Live(bridge) = &self.data {
            let _ = bridge.send_client_frame(serde_json::json!({
                "type": "machine_select",
                "machine": machine,
            }));
        }
        self.selected_machine = machine;
        self.selected_workspace = None;
        self.rebuild_model();
        cx.notify();
    }

    fn focus_tab(&mut self, tab_id: String, cx: &mut Context<Self>) {
        let machine = self.selected_machine.clone();
        if let DataSource::Live(bridge) = &self.data {
            bridge.focus_tab(&machine, &tab_id);
        }
        cx.notify();
    }

    fn focus_pane(&mut self, pane_id: String, cx: &mut Context<Self>) {
        let machine = self.selected_machine.clone();
        if let DataSource::Live(bridge) = &self.data {
            bridge.focus_pane(&machine, &pane_id);
        }
        cx.notify();
    }

    /* --------------------- palette / goto (issue #645) ------------------ */

    /// Snapshot lookup shared by goto entries and machine-target
    /// selection — `None` for machines without delivered data.
    fn snapshot_for(&self, machine: &str) -> Option<&SessionSnapshot> {
        match &self.data {
            DataSource::Live(b) => b.snapshots.get(machine),
            DataSource::Fixture(f) => f.snapshots.get(machine),
        }
    }

    /// Machine list + snapshots for goto row building — the same
    /// triple `buildGotoRows` consumes in the TS dialog (branch index
    /// empty until the worktree port lands; see `palette` module docs).
    fn goto_rows(&self) -> Vec<GotoRow> {
        let (machines, snapshots) = match &self.data {
            DataSource::Live(b) => (b.machines.as_slice(), &b.snapshots),
            DataSource::Fixture(f) => (f.machines.as_slice(), &f.snapshots),
        };
        let empty_index = HashMap::new();
        let mut entries = Vec::new();
        for m in machines {
            // `machines.filter(!machineStale)` + snapshot-required,
            // exactly like GotoDialog's `useMemo`.
            if palette::machine_stale(m.status.as_deref()) {
                continue;
            }
            let Some(id) = m.id.as_deref() else {
                continue;
            };
            if let Some(snap) = snapshots.get(id) {
                entries.push((m, snap, &empty_index));
            }
        }
        let built = build_goto_rows(&entries);
        filter_goto_rows(&built, &self.goto_query)
    }

    /// Filtered palette rows for the current query.
    fn palette_filtered(&self) -> Vec<PaletteAction> {
        let actions = palette::build_palette_actions(&self.model);
        palette::filter_palette_actions(&actions, &self.palette_query)
    }

    /// Return key dispatch to the shell root after an overlay closes —
    /// the TS dialogs restore focus to the pane terminal; until #641
    /// owns terminal focus, the root handle keeps the global chords
    /// reachable.
    fn refocus_root(&mut self, window: &mut Window) {
        if !self.palette_open && !self.goto_open {
            let fh = self.root_focus.clone();
            window.focus(&fh);
        }
    }

    fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette_open = !self.palette_open;
        if self.palette_open {
            // Fresh query on every open (issue #417); the goto picker
            // cannot coexist — it has its own modal stack in TS but a
            // single overlay slot here.
            self.palette_query.clear();
            self.palette_index = 0;
            self.goto_open = false;
            let fh = self.palette_focus.clone();
            window.focus(&fh);
        } else {
            self.refocus_root(window);
        }
        cx.notify();
    }

    fn open_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_open = true;
        self.goto_index = 0;
        // Query persists across open/close — GotoDialog stays mounted
        // in TS and never resets `query`.
        let fh = self.goto_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    fn close_goto(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_open = false;
        self.refocus_root(window);
        cx.notify();
    }

    /// `jumpTo` in GotoDialog.tsx: selectWorkspace always; tab ->
    /// `tab.focus`, pane -> `pane.focus` (the `refocusPane` DOM step has
    /// no GPUI analogue until the terminal surface owns focus — #641).
    fn goto_jump(&mut self, row: &GotoRow, window: &mut Window, cx: &mut Context<Self>) {
        self.select_workspace(row.machine.clone(), row.workspace_id.clone(), cx);
        match row.kind {
            state_projections::GotoKind::Workspace => {}
            state_projections::GotoKind::Tab => {
                if let Some(tab_id) = &row.tab_id {
                    self.bridge_rpc(
                        &row.machine,
                        "tab.focus",
                        serde_json::json!({ "tab_id": tab_id }),
                    );
                }
            }
            state_projections::GotoKind::Pane => {
                if let Some(pane_id) = &row.pane_id {
                    self.bridge_rpc(
                        &row.machine,
                        "pane.focus",
                        serde_json::json!({ "pane_id": pane_id }),
                    );
                }
            }
        }
        self.goto_open = false;
        self.refocus_root(window);
        cx.notify();
    }

    /// Live-only RPC — fixture mounts have no bridge, so mutating
    /// actions are honest no-ops there (selection actions still work
    /// because they are local view state).
    fn bridge_rpc(&self, machine: &str, method: &str, params: serde_json::Value) {
        if let DataSource::Live(bridge) = &self.data {
            let _ = bridge.rpc(machine, method, params);
        }
    }

    /// Machine row semantics (`Machine: <label>`): bring the session
    /// up, then select the machine's herdr-focused (or first)
    /// workspace — the palette `run` closure's ensureMachine+select
    /// pair. Without a snapshot the machine selection alone stands
    /// (the TS fallback navigates to settings, which is not ported).
    fn select_machine_target(&mut self, machine: String, cx: &mut Context<Self>) {
        self.select_machine(machine.clone(), cx);
        let workspace = self.snapshot_for(&machine).and_then(|s| {
            s.focused_workspace_id.clone().or_else(|| {
                s.workspaces
                    .as_deref()
                    .unwrap_or(&[])
                    .first()
                    .and_then(|w| w.workspace_id.clone())
            })
        });
        if let Some(ws) = workspace {
            self.select_workspace(machine, ws, cx);
        }
    }

    /// Run one palette row — the `run` closures of CommandMenu.tsx.
    /// The palette always closes after running (TS `onOpenChange(false)`).
    fn run_palette_action(
        &mut self,
        action: &PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        let content_machine = self
            .model
            .content
            .as_ref()
            .map(|c| c.machine.clone())
            .unwrap_or_else(|| self.selected_machine.clone());
        match &action.command {
            PaletteCommand::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            PaletteCommand::OpenGoto => self.open_goto(window, cx),
            PaletteCommand::SetAppearance { mode } => self.appearance = *mode,
            PaletteCommand::SelectWorkspace {
                machine,
                workspace_id,
            } => self.select_workspace(machine.clone(), workspace_id.clone(), cx),
            PaletteCommand::SelectMachine { machine } => {
                self.select_machine_target(machine.clone(), cx)
            }
            PaletteCommand::NewWorkspace { machine } => {
                self.bridge_rpc(
                    machine,
                    "workspace.create",
                    serde_json::json!({ "focus": true }),
                );
                // `newWorkspace` navigates to the default route — the
                // herdr-focused workspace shows again.
                self.selected_workspace = None;
            }
            PaletteCommand::NewTab { workspace_id } => {
                if !workspace_id.is_empty() {
                    self.bridge_rpc(
                        &content_machine,
                        "tab.create",
                        serde_json::json!({ "workspace_id": workspace_id, "focus": true }),
                    );
                }
            }
            PaletteCommand::SplitRight { pane_id } => {
                if let Some(pane_id) = pane_id {
                    self.bridge_rpc(
                        &content_machine,
                        "pane.split",
                        serde_json::json!({
                            "direction": "right",
                            "target_pane_id": pane_id,
                            "focus": true,
                        }),
                    );
                }
            }
            PaletteCommand::ToggleZoom { pane_id } => {
                if let Some(pane_id) = pane_id {
                    self.bridge_rpc(
                        &content_machine,
                        "pane.zoom",
                        serde_json::json!({ "pane_id": pane_id }),
                    );
                }
            }
            PaletteCommand::TabMove {
                tab_id,
                insert_index,
            } => {
                self.bridge_rpc(
                    &content_machine,
                    "tab.move",
                    serde_json::json!({ "tab_id": tab_id, "insert_index": insert_index }),
                );
            }
            PaletteCommand::WorkspaceMove {
                workspace_id,
                insert_index,
            } => {
                let machine = content_machine.clone();
                self.bridge_rpc(
                    &machine,
                    "workspace.move",
                    serde_json::json!({
                        "workspace_id": workspace_id,
                        "insert_index": insert_index,
                    }),
                );
            }
            PaletteCommand::PaneSwap { pane_id, direction } => {
                self.bridge_rpc(
                    &content_machine,
                    "pane.swap",
                    serde_json::json!({
                        "pane_id": pane_id,
                        "direction": direction.as_str(),
                    }),
                );
            }
            PaletteCommand::PaneFocus { pane_id, direction } => {
                self.bridge_rpc(
                    &content_machine,
                    "pane.focus_direction",
                    serde_json::json!({
                        "pane_id": pane_id,
                        "direction": direction.as_str(),
                    }),
                );
            }
        }
        self.rebuild_model();
        self.refocus_root(window);
        cx.notify();
    }

    /// Global chords — the `window` keydown listeners of App.tsx
    /// (⌘K/Ctrl+K palette) and AppShell.tsx (⌘B sidebar, macOS Meta
    /// only). While an overlay owns focus its own handler runs and this
    /// one stays out of the way.
    fn handle_shell_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette_open || self.goto_open {
            return;
        }
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        if shortcuts::palette_chord(&ks.key, &mods) {
            self.toggle_palette(window, cx);
            return;
        }
        // TS registers ⌘B unconditionally but `metaKey` only exists on
        // macOS in practice; the palette hint is macOS-gated the same
        // way (`isMacPlatform()`).
        if shortcuts::is_mac() && shortcuts::matches(&shortcuts::SHORTCUT_SIDEBAR, &ks.key, &mods) {
            self.sidebar_open = !self.sidebar_open;
            cx.notify();
        }
    }

    /// Palette key handling — cmdk semantics: Esc closes, arrows move
    /// the highlight, Enter runs, printable chars extend the query.
    /// The palette chord still toggles closed (App.tsx listener is
    /// global in TS too).
    fn handle_palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        if shortcuts::palette_chord(&ks.key, &mods) {
            self.palette_open = false;
            self.refocus_root(window);
            cx.notify();
            return;
        }
        let filtered = self.palette_filtered();
        let len = filtered.len();
        match ks.key.as_str() {
            "escape" => {
                self.palette_open = false;
                self.refocus_root(window);
            }
            "up" => {
                self.palette_index = self.palette_index.saturating_sub(1);
            }
            "down" => {
                self.palette_index = (self.palette_index + 1).min(len.saturating_sub(1));
            }
            "enter" => {
                let index = self.palette_index.min(len.saturating_sub(1));
                if let Some(action) = filtered.get(index).cloned() {
                    self.run_palette_action(&action, window, cx);
                    return;
                }
            }
            "backspace" => {
                self.palette_query.pop();
                self.palette_index = 0;
            }
            _ => {
                if let Some(c) = &ks.key_char {
                    // Modified keystrokes are chords, not text — same
                    // guard the DOM input applies implicitly.
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        self.palette_query.push_str(c);
                        self.palette_index = 0;
                    }
                }
            }
        }
        cx.notify();
    }

    /// Go-to picker keys — same vocabulary as the palette; Enter jumps
    /// the highlighted row (`$first` default like cmdk).
    fn handle_goto_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        // App.tsx's chord is global: ⌘K while the picker is open opens
        // the palette — the picker closes so two modals never stack.
        if shortcuts::palette_chord(&ks.key, &Mods::from_gpui(&ks.modifiers)) {
            self.goto_open = false;
            self.palette_open = true;
            self.palette_query.clear();
            self.palette_index = 0;
            let fh = self.palette_focus.clone();
            window.focus(&fh);
            cx.notify();
            return;
        }
        let rows = self.goto_rows();
        let len = rows.len();
        match ks.key.as_str() {
            "escape" => self.close_goto(window, cx),
            "up" => {
                self.goto_index = self.goto_index.saturating_sub(1);
            }
            "down" => {
                self.goto_index = (self.goto_index + 1).min(len.saturating_sub(1));
            }
            "enter" => {
                let index = self.goto_index.min(len.saturating_sub(1));
                if let Some(row) = rows.get(index).cloned() {
                    self.goto_jump(&row, window, cx);
                    return;
                }
            }
            "backspace" => {
                self.goto_query.pop();
                self.goto_index = 0;
            }
            _ => {
                if let Some(c) = &ks.key_char {
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        self.goto_query.push_str(c);
                        self.goto_index = 0;
                    }
                }
            }
        }
        cx.notify();
    }
}

/* ------------------------------- helpers ------------------------------- */

/// Token palette for the effective appearance: the in-memory override
/// wins, `System` follows the OS (`window.appearance()`).
fn palette_for(appearance: WindowAppearance, override_mode: AppearanceMode) -> Palette {
    match override_mode {
        AppearanceMode::Light => tokens::light(),
        AppearanceMode::Dark => tokens::dark(),
        AppearanceMode::System => match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => tokens::light(),
            _ => tokens::dark(),
        },
    }
}

/// `"{machine}:{pane_id}"` — pane ids are only unique per machine.
fn terminal_key(machine: &str, pane_id: &str) -> String {
    format!("{machine}:{pane_id}")
}

fn badge_variant(tone: StatusTone) -> BadgeVariant {
    match tone {
        StatusTone::Neutral => BadgeVariant::Secondary,
        StatusTone::Info => BadgeVariant::Info,
        StatusTone::Success => BadgeVariant::Success,
        StatusTone::Warning => BadgeVariant::Warning,
        StatusTone::Error => BadgeVariant::Error,
    }
}

/* -------------------------------- render -------------------------------- */

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_appearance_observer(window, cx);
        self.ensure_root_focus(window);
        let p = palette_for(window.appearance(), self.appearance);
        // Mount/detach/subscribe pane terminals against the current
        // canvas before any element borrows `self.terminals`.
        self.sync_terminals(&p, cx);
        let model = self.model.clone();
        let multi_machine = model.sidebar.len() > 1;

        let mut root = div()
            .id("shell.root")
            .debug_selector(|| "shell.root".to_string())
            .size_full()
            .relative()
            .flex()
            .flex_row()
            .bg(p.background)
            .text_color(p.foreground)
            .track_focus(&self.root_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_shell_key(event, window, cx);
            }));

        if self.sidebar_open {
            root = root.child(self.render_sidebar(&p, &model, multi_machine, cx));
        }
        root = root.child(self.render_main(&p, &model, cx));
        // Overlays mount last so they paint above the shell.
        if self.palette_open {
            root = root.child(self.render_palette_overlay(&p, cx));
        }
        if self.goto_open {
            root = root.child(self.render_goto_overlay(&p, cx));
        }
        root
    }
}

impl AppView {
    /* ------------------------------ sidebar ------------------------------ */

    fn render_sidebar(
        &self,
        p: &Palette,
        model: &ShellModel,
        multi_machine: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut sidebar = div()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .bg(p.sidebar)
            .border_r_1()
            .border_color(p.sidebar_border);

        // Header — brand row inside the 52px topbar band (app-shell §1.1).
        sidebar = sidebar.child(
            div()
                .h(px(TOPBAR_HEIGHT))
                .flex()
                .items_center()
                .px(px(12.0))
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("herdr-t3"),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.sidebar_muted_foreground)
                        .child("GPUI"),
                ),
        );

        // Body — machine groups + workspace rows, scrollable.
        let mut body = div()
            .id("shell.sidebar.list")
            .debug_selector(|| "shell.sidebar.list".to_string())
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .px(px(8.0))
            .pb(px(8.0));

        for group in &model.sidebar {
            if multi_machine {
                body = body.child(self.render_machine_header(p, group, cx));
            }
            for row in &group.workspaces {
                body = body.child(self.render_workspace_row(p, row, cx));
            }
            if group.workspaces.is_empty() {
                body = body.child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .text_size(px(12.0))
                        .text_color(p.sidebar_muted_foreground)
                        .child(if group.machine.has_snapshot {
                            "No workspaces".to_string()
                        } else {
                            format!(
                                "{} — {}",
                                group.machine.label,
                                status_label(Some(&group.machine.status))
                            )
                        }),
                );
            }
        }
        sidebar = sidebar.child(body);

        // Footer — connection status + last error (honest state, never
        // a fake "connected").
        let mut footer = div()
            .flex()
            .flex_col()
            .px(px(12.0))
            .py(px(8.0))
            .gap(px(4.0))
            .border_t_1()
            .border_color(p.sidebar_border);
        let (status_text, tone) = if model.connected {
            ("connected".to_string(), StatusTone::Success)
        } else if !model.errors.is_empty() || model.pending_machines.len() > model.sidebar.len() {
            ("unavailable".to_string(), StatusTone::Error)
        } else {
            ("connecting…".to_string(), StatusTone::Warning)
        };
        footer = footer.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    Badge::new("shell.status", status_text)
                        .variant(badge_variant(tone))
                        .size(ui_kit::primitives::BadgeSize::Sm)
                        .render(p),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.sidebar_muted_foreground)
                        .child(format!("{} machine(s)", model.sidebar.len())),
                ),
        );
        if let Some(err) = model.errors.last() {
            footer = footer.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.destructive)
                    .child(err.clone()),
            );
        }
        sidebar.child(footer)
    }

    fn render_machine_header(
        &self,
        p: &Palette,
        group: &crate::model::SidebarGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine_id = group.machine.id.clone();
        let label = group.machine.label.clone();
        let status = group.machine.status.clone();
        let tone = group.machine.tone;
        let enabled = group.machine.enabled;
        let hover_bg = p.sidebar_row_hover;
        div()
            .id(SharedString::from(format!("machine.{}", group.machine.id)))
            .debug_selector({
                let id = machine_id.clone();
                move || format!("machine.item.{id}")
            })
            .mt(px(8.0))
            .mb(px(2.0))
            .px(px(8.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .justify_between()
            .rounded(px(6.0))
            .when(enabled, |el| {
                el.cursor_pointer().hover(move |s| s.bg(hover_bg))
            })
            .when(!enabled, |el| el.opacity(0.55))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.sidebar_muted_foreground)
                    .child(label.to_uppercase()),
            )
            .child(
                Badge::new(
                    SharedString::from(format!("machine.status.{machine_id}")),
                    status_label(Some(&status)),
                )
                .variant(badge_variant(tone))
                .size(ui_kit::primitives::BadgeSize::Sm)
                .render(p),
            )
            .when(enabled, |el| {
                el.on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.select_machine(machine_id.clone(), cx);
                }))
            })
    }

    fn render_workspace_row(
        &self,
        p: &Palette,
        row: &crate::model::WorkspaceRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine = row.machine.clone();
        let ws_id = row.workspace_id.clone();
        let title = row.title.clone();
        let agent_status = row.agent_status.clone();
        let meta = format!("{} tab(s) · {} pane(s)", row.tab_count, row.pane_count);
        let selected = row.selected;
        let hover_bg = p.sidebar_row_hover;
        let selected_bg = p.sidebar_row_selected;
        let mut el = div()
            .id(SharedString::from(format!(
                "workspace.{}.{}",
                row.machine, row.workspace_id
            )))
            .debug_selector({
                let m = row.machine.clone();
                let w = row.workspace_id.clone();
                move || format!("workspace.item.{m}:{w}")
            })
            .h(px(44.0))
            .px(px(8.0))
            .mb(px(2.0))
            .flex()
            .flex_col()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(selected, move |el| el.bg(selected_bg))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.0))
                            .font_weight(if selected {
                                gpui::FontWeight::MEDIUM
                            } else {
                                gpui::FontWeight::NORMAL
                            })
                            .text_color(p.sidebar_foreground)
                            .child(title),
                    )
                    .when_some(agent_status.clone(), |el, st| {
                        el.child(
                            Badge::new(SharedString::from(format!("ws.agent.{ws_id}")), st)
                                .variant(badge_variant(status_tone(agent_status.as_deref())))
                                .size(ui_kit::primitives::BadgeSize::Sm)
                                .render(p),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.sidebar_muted_foreground)
                    .child(meta),
            );
        el = el.on_click(cx.listener(move |view, _ev, _win, cx| {
            view.select_workspace(machine.clone(), ws_id.clone(), cx);
        }));
        el
    }

    /* ------------------------------- main -------------------------------- */

    fn render_main(
        &self,
        p: &Palette,
        model: &ShellModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut main = div().flex_1().h_full().flex().flex_col().bg(p.background);

        // 52px topbar: sidebar toggle + breadcrumb (machine › workspace).
        let mut topbar = div()
            .h(px(TOPBAR_HEIGHT))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0));
        topbar = topbar.child(
            Button::new(
                "nav.sidebar-toggle",
                if self.sidebar_open { "«" } else { "»" },
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::IconSm)
            .selector("nav.sidebar-toggle")
            .on_click(cx.listener(|view, _ev, _win, cx| {
                view.sidebar_open = !view.sidebar_open;
                cx.notify();
            }))
            .render(p, false, false),
        );
        let (crumb_machine, crumb_ws) = model
            .content
            .as_ref()
            .map(|c| (c.machine.clone(), c.title.clone()))
            .unwrap_or_else(|| (model.selected_machine.clone(), String::new()));
        topbar = topbar.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.muted_foreground)
                        .child(crumb_machine),
                )
                .when(!crumb_ws.is_empty(), |el| {
                    el.child(div().text_color(p.muted_foreground).child("›"))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child(crumb_ws),
                        )
                }),
        );
        main = main.child(topbar);
        main = main.child(Separator::new("shell.topbar.sep").render(p));

        // Tab strip for the selected workspace's active tab list.
        if let Some(content) = &model.content {
            main = main.child(self.render_tabstrip(p, content, cx));
        }

        // Canvas.
        main.child(self.render_canvas(p, model, cx))
    }

    fn render_tabstrip(
        &self,
        p: &Palette,
        content: &crate::model::ContentModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut strip = div()
            .id("shell.tabstrip")
            .debug_selector(|| "shell.tabstrip".to_string())
            .h(px(TABSTRIP_HEIGHT))
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .border_b_1()
            .border_color(p.border)
            .overflow_x_scroll();

        if content.tabs.is_empty() {
            strip = strip.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("No tabs"),
            );
        }
        for tab in &content.tabs {
            let tab_id = tab.tab_id.clone();
            let selected = tab.selected;
            let title = tab.title.clone();
            let agent = tab.agent_status.clone();
            let hover_bg = p.accent;
            let selected_bg = p.secondary;
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("tab.{}", tab.tab_id)))
                    .debug_selector({
                        let id = tab_id.clone();
                        move || format!("tab.item.{id}")
                    })
                    .h(px(28.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .when(selected, move |el| el.bg(selected_bg))
                    .hover(move |s| s.bg(hover_bg))
                    .child(title)
                    .when_some(agent, |el, st| {
                        el.child(
                            Badge::new(SharedString::from(format!("tab.agent.{tab_id}")), st)
                                .variant(badge_variant(status_tone(tab.agent_status.as_deref())))
                                .size(ui_kit::primitives::BadgeSize::Sm)
                                .render(p),
                        )
                    })
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.focus_tab(tab_id.clone(), cx);
                    })),
            );
        }
        strip
    }

    fn render_canvas(
        &self,
        p: &Palette,
        model: &ShellModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut canvas = div()
            .id("shell.canvas")
            .debug_selector(|| "shell.canvas".to_string())
            .flex_1()
            .relative()
            .overflow_hidden()
            .p(px(8.0));

        match &model.content {
            None => {
                canvas = canvas.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.muted_foreground)
                                .child(if model.connected {
                                    "Select a workspace".to_string()
                                } else {
                                    "Waiting for herdr…".to_string()
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.muted_foreground)
                                .child(
                                    "herdr-t3 GPUI host — workspace, tab and pane structure render from live snapshots; the terminal surface lands in #620.",
                                ),
                        ),
                );
            }
            Some(content) => {
                // Capability honesty (contract C5.8): backend features
                // herdr did not advertise are named, not implied —
                // overlaid at the canvas foot so pane frames (absolute
                // fractions of the whole area) stay undisturbed.
                if !content.unavailable.is_empty() {
                    canvas = canvas.child(
                        div()
                            .absolute()
                            .bottom(px(8.0))
                            .left(px(8.0))
                            .right(px(8.0))
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(format!(
                                "Unavailable on this backend: {}",
                                content.unavailable.join(", ")
                            )),
                    );
                }
                if content.canvas.is_empty() {
                    canvas = canvas.child(
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(p.muted_foreground)
                            .child("This workspace has no panes"),
                    );
                }
                for pane in &content.canvas {
                    canvas = canvas.child(self.render_pane(p, pane, &content.machine, cx));
                }
            }
        }
        canvas
    }

    fn render_pane(
        &self,
        p: &Palette,
        pane: &CanvasPane,
        machine: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (x, y, w, h) = pane.frame;
        let pane_id = pane.pane_id.clone();
        let focused = pane.focused;
        let closed = pane.closed;
        let title = pane.title.clone();
        let state_text = pane_state_text(pane);
        let border = if focused { p.ring } else { p.border };
        let pane_for_click = pane_id.clone();
        let hover_border = p.input;
        // "Take over terminal" (issue #644): the TS banner offers it only
        // when the close reason names another attached client.
        let can_takeover = closed
            && pane
                .closed_reason
                .as_deref()
                .map(|r| r.contains("attached client"))
                .unwrap_or(false);
        let takeover_machine = machine.to_string();
        let takeover_pane = pane_id.clone();
        // The mounted terminal surface for this pane (issue #641) —
        // `None` for no-terminal/closed/detached states, which keep
        // the honest placeholder caption.
        let terminal = self
            .terminals
            .get(&terminal_key(machine, &pane.pane_id))
            .map(|t| t.view.clone());
        let has_terminal = terminal.is_some();

        div()
            .id(SharedString::from(format!("pane.{}", pane.pane_id)))
            .debug_selector({
                let id = pane_id.clone();
                move || format!("canvas.pane.{id}")
            })
            .absolute()
            .left(gpui::relative(x as f32))
            .top(gpui::relative(y as f32))
            .w(gpui::relative(w as f32))
            .h(gpui::relative(h as f32))
            .p(px(4.0))
            .child(
                div()
                    .id(SharedString::from(format!("pane.body.{pane_id}")))
                    .size_full()
                    .flex()
                    .flex_col()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(border)
                    .bg(p.card)
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |s| s.border_color(hover_border))
                    .child(
                        // Pane chrome strip: title + state badge.
                        div()
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .border_b_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.0))
                                    .font_weight(if focused {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(p.card_foreground)
                                    .child(title),
                            )
                            .when(closed, |el| {
                                el.child(
                                    Badge::new(
                                        SharedString::from(format!("pane.closed.{pane_id}")),
                                        "closed",
                                    )
                                    .variant(BadgeVariant::Warning)
                                    .size(ui_kit::primitives::BadgeSize::Sm)
                                    .render(p),
                                )
                            })
                            .when(can_takeover, |el| {
                                el.child(
                                    Button::new(
                                        SharedString::from(format!("pane.takeover.{pane_id}")),
                                        "Take over",
                                    )
                                    .variant(ButtonVariant::Outline)
                                    .size(ButtonSize::Sm)
                                    .selector(SharedString::from(format!(
                                        "pane.takeover.{pane_id}"
                                    )))
                                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                                        view.take_over_terminal(
                                            takeover_machine.clone(),
                                            takeover_pane.clone(),
                                            cx,
                                        );
                                    }))
                                    .render(p, false, false),
                                )
                            }),
                    )
                    // Terminal region: the real `TerminalView` surface
                    // when mounted (issue #641); honest placeholder
                    // caption for no-terminal/closed states.
                    .when_some(terminal, |el, view| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("term.{pane_id}")))
                                .debug_selector({
                                    let id = pane_id.clone();
                                    move || format!("terminal.surface.{id}")
                                })
                                .flex_1()
                                .min_h(gpui::px(0.0))
                                .child(view),
                        )
                    })
                    .when(!has_terminal, |el| {
                        el.child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .bg(p.terminal_background)
                                .child(
                                    div()
                                        .font_family("Menlo")
                                        .text_size(px(12.0))
                                        .text_color(p.terminal_foreground)
                                        .child(format!("{pane_id}")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(p.muted_foreground)
                                        .child(state_text.clone()),
                                ),
                        )
                    })
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.focus_pane(pane_for_click.clone(), cx);
                    })),
            )
    }

    /* ------------------------- overlays (#645) -------------------------- */

    /// Command palette overlay — `CommandMenu.tsx` + `command.tsx`
    /// semantics: centered dialog, query input, grouped action rows,
    /// footer key hints. Selectors mirror the ui-test-host vocabulary
    /// (`palette.*`, `goto.*`) for future conformance reuse.
    fn render_palette_overlay(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let filtered = self.palette_filtered();
        let groups = palette::palette_groups(filtered.clone());
        let flat_len = filtered.len();
        let selected = self.palette_index.min(flat_len.saturating_sub(1));

        let mut list = div()
            .id("palette.list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(4.0))
            .pb(px(4.0));

        let mut index = 0usize;
        for (group, items) in &groups {
            list = list.child(
                div()
                    .px(px(12.0))
                    .pt(px(8.0))
                    .pb(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.muted_foreground)
                    .child(group.label()),
            );
            for item in items {
                let row_index = index;
                index += 1;
                list = list.child(self.render_palette_row(p, item, row_index, selected, cx));
            }
        }
        if flat_len == 0 {
            list = list.child(
                div()
                    .py(px(24.0))
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("No results found."),
            );
        }

        let panel = div()
            .id("palette.dialog")
            .debug_selector(|| "palette.dialog".to_string())
            .track_focus(&self.palette_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_palette_key(event, window, cx);
            }))
            .w(px(560.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            // Query input — ui-kit Input is the visual contract; the
            // query text itself is edited by `handle_palette_key`.
            .child(
                div()
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        Input::new("palette.input")
                            .value(self.palette_query.clone())
                            .placeholder("Type a command or search workspaces…")
                            .focused(true)
                            .render(p)
                            .debug_selector(|| "palette.input".to_string()),
                    ),
            )
            .child(div().h(px(340.0)).flex().flex_col().child(list))
            .child(self.render_overlay_footer(p, flat_len > 0, "palette.hint", "Jump"));

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(120.0))
            .bg(gpui::rgba(0x00000055))
            .child(panel)
    }

    fn render_palette_row(
        &self,
        p: &Palette,
        item: &PaletteAction,
        row_index: usize,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_selected = row_index == selected;
        let action = item.clone();
        let shortcut = item.shortcut.clone();
        let drill_in = item.drill_in;
        let mut row = div()
            .id(SharedString::from(format!("palette.action.{}", item.id)))
            .debug_selector({
                let id = item.id.clone();
                move || format!("palette.action.{id}")
            })
            .mx(px(4.0))
            .h(px(30.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .when(is_selected, |el| el.bg(p.accent))
            .hover(move |s| s.bg(p.accent))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(item.label.clone()),
            );
        if drill_in {
            row = row.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("›"),
            );
        }
        if let Some(kbd) = shortcut {
            row = row.child(
                Kbd::new(SharedString::from(format!("palette.kbd.{}", item.id)), kbd).render(p),
            );
        }
        row.on_click(cx.listener(move |view, _ev, window, cx| {
            view.run_palette_action(&action, window, cx);
        }))
    }

    /// Footer key hints shared by both overlays — `CommandFooter` in
    /// the TS dialog. Selection hints only render when there is
    /// something to select (issue #417); Esc always shows.
    fn render_overlay_footer(
        &self,
        p: &Palette,
        has_results: bool,
        id_prefix: &str,
        select_label: &str,
    ) -> impl IntoElement {
        let mut footer = div()
            .h(px(36.0))
            .flex()
            .items_center()
            .gap(px(16.0))
            .px(px(12.0))
            .border_t_1()
            .border_color(p.border)
            .text_size(px(11.0))
            .text_color(p.muted_foreground);
        if has_results {
            footer = footer
                .child(overlay_hint(
                    p,
                    &format!("{id_prefix}.nav"),
                    &["↑", "↓"],
                    "Navigate",
                ))
                .child(overlay_hint(
                    p,
                    &format!("{id_prefix}.select"),
                    &["Enter"],
                    select_label,
                ));
        }
        footer.child(overlay_hint(
            p,
            &format!("{id_prefix}.close"),
            &["Esc"],
            "Close",
        ))
    }

    /// Go-to picker overlay — `GotoDialog.tsx`: same dialog chrome,
    /// rows grouped under workspace headers (`groupRows` port).
    fn render_goto_overlay(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.goto_rows();
        let groups = palette::group_goto_rows(rows.clone(), self.model.sidebar.len() > 1);
        let flat_len = rows.len();
        let selected = self.goto_index.min(flat_len.saturating_sub(1));

        let mut list = div()
            .id("goto.list")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(4.0))
            .pb(px(4.0));

        let mut index = 0usize;
        for group in &groups {
            list = list.child(
                div()
                    .px(px(12.0))
                    .pt(px(8.0))
                    .pb(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.muted_foreground)
                    .child(group.label.clone()),
            );
            for row in &group.rows {
                let row_index = index;
                index += 1;
                list = list.child(self.render_goto_row(p, row, row_index, selected, cx));
            }
        }
        if flat_len == 0 {
            list = list.child(
                div()
                    .py(px(24.0))
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("No matches."),
            );
        }

        let panel = div()
            .id("goto.dialog")
            .debug_selector(|| "goto.dialog".to_string())
            .track_focus(&self.goto_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_goto_key(event, window, cx);
            }))
            .w(px(560.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .child(
                div()
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        Input::new("goto.input")
                            .value(self.goto_query.clone())
                            .placeholder(
                                "Go to workspace, tab or pane — status: blocked/working/idle/done",
                            )
                            .focused(true)
                            .render(p)
                            .debug_selector(|| "goto.input".to_string()),
                    ),
            )
            .child(div().h(px(340.0)).flex().flex_col().child(list))
            .child(self.render_overlay_footer(p, flat_len > 0, "goto.hint", "Jump"));

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .pt(px(120.0))
            .bg(gpui::rgba(0x00000055))
            .child(panel)
    }

    fn render_goto_row(
        &self,
        p: &Palette,
        row: &GotoRow,
        row_index: usize,
        selected: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_selected = row_index == selected;
        let row_for_click = row.clone();
        // TS indents pane rows deeper than tab rows (`ms-8`/`ms-4`).
        let indent = match row.kind {
            state_projections::GotoKind::Workspace => 0.0,
            state_projections::GotoKind::Tab => 16.0,
            state_projections::GotoKind::Pane => 32.0,
        };
        let detail = row
            .detail
            .clone()
            .map(|d| {
                if row.current {
                    format!("{d} · current")
                } else {
                    d
                }
            })
            .or_else(|| row.current.then(|| "current".to_string()));

        let mut el = div()
            .id(SharedString::from(format!("goto.row.{}", row.id)))
            .debug_selector({
                let id = row.id.clone();
                move || format!("goto.row.{id}")
            })
            .mx(px(4.0))
            .min_h(px(36.0))
            .py(px(4.0))
            .pl(px(indent + 8.0))
            .pr(px(12.0))
            .flex()
            .flex_col()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(13.0))
            .when(is_selected, |el| el.bg(p.accent))
            .hover(move |s| s.bg(p.accent));
        el = el.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    Badge::new(
                        SharedString::from(format!("goto.kind.{}", row.id)),
                        row.kind.as_str(),
                    )
                    .variant(BadgeVariant::Secondary)
                    .size(ui_kit::primitives::BadgeSize::Sm)
                    .render(p),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(row.label.clone()),
                )
                .when_some(row.meta.clone(), |el, meta| {
                    el.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(p.muted_foreground)
                            .child(meta),
                    )
                }),
        );
        if let Some(detail) = detail {
            el = el.child(
                div()
                    .pl(px(46.0))
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(detail),
            );
        }
        el.on_click(cx.listener(move |view, _ev, window, cx| {
            view.goto_jump(&row_for_click, window, cx);
        }))
    }
}

/// One footer hint group: `Kbd` chips + a muted label (KbdGroup in
/// the TS footer).
fn overlay_hint(p: &Palette, id: &str, keys: &[&str], label: &str) -> impl IntoElement {
    let mut el = div()
        .id(SharedString::from(id.to_string()))
        .flex()
        .items_center()
        .gap(px(4.0));
    for (i, key) in keys.iter().enumerate() {
        el = el.child(
            Kbd::new(SharedString::from(format!("{id}.k{i}")), (*key).to_string()).render(p),
        );
    }
    el.child(
        div()
            .text_color(p.muted_foreground)
            .child(label.to_string()),
    )
}

/// Honest placeholder caption per pane terminal state.
fn pane_state_text(pane: &CanvasPane) -> String {
    if pane.closed {
        return "terminal detached".to_string();
    }
    match &pane.terminal_state {
        PaneTerminalState::AttachPending => "terminal attach pending (#620)".to_string(),
        PaneTerminalState::NoTerminal => "no terminal for this pane".to_string(),
    }
}

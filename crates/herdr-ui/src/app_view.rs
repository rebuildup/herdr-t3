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
    div, px, App, ClickEvent, Context, Div, FocusHandle, KeyDownEvent, Render, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Subscription, Window, WindowAppearance,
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

use crate::bridge_host::{BridgeHost, TerminalInbound, LOCAL_MACHINE};
use crate::dialogs::{self, DialogState, RenameKind, RenameTarget};
use crate::model::{
    build_shell_model, status_label, status_tone, CanvasPane, PaneTerminalState, ShellModel,
    StatusTone,
};
use crate::palette::{self, AppearanceMode, PaletteAction, PaletteCommand};
use crate::pane_terminal::{
    create_terminal_view, pane_client_id, surface_colors, PaneIo, PaneLink, PaneTerminal,
};
use crate::plugins::{
    self, CallState, CapabilityState, PluginEntry, PluginPanel, PluginVerdict, ProbeState,
};
use crate::settings::{AppSettings, NotificationPosition, SettingsSection, SettingsTextField};
use crate::shortcuts::{self, Mods};
use crate::worktrees::WorktreeIndex;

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
    /// Client frames the plugin panel issued (`plugin_list` /
    /// `plugin_call`, issue #668) — fixture mounts record them here
    /// instead of sending them to a hub; tests answer through
    /// [`AppView::inject_plugin_result`].
    pub plugin_requests: Vec<serde_json::Value>,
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
    /// App settings (`src/lib/settings.ts` port, issue #657) —
    /// in-memory until the B7 Rust-owned schema lands
    /// (`settings-persistence@1`).
    settings: AppSettings,
    /// Settings modal state (`SettingsModal.tsx`): open flag, active
    /// section, focus handle and the one free-text field being edited
    /// (font family — the only text input the TS modal exposes).
    settings_open: bool,
    settings_section: SettingsSection,
    settings_focus: FocusHandle,
    settings_editing: Option<SettingsTextField>,
    settings_draft: String,
    /// Modal dialog state (`dialogs.rs`) — confirm-close-workspace and
    /// rename. Renders above every other overlay.
    dialog: Option<DialogState>,
    dialog_focus: FocusHandle,
    /// Worktree → branch resolution (`src/shell/worktrees.ts` port,
    /// issue #657): per-machine `worktree.list` caches feeding the
    /// `${machine}\n${workspace_id}` → branch index that titles,
    /// sidebar rows, palette keywords and go-to rows consume.
    worktrees: WorktreeIndex,
    /// Deferred `focusPaneTerminal` (issue #657): palette rows marked
    /// `refocusPane` and go-to jumps set this; the next render pass
    /// focuses the mounted terminal of the *currently* focused pane —
    /// the TS `setTimeout(0)` analogue that waits for the pushed
    /// snapshot to mark the new focus.
    pending_refocus: bool,
    /// Set once the root focus handle has been claimed.
    root_focused: bool,
    /// Plugin right-panel state (`plugins.rs`, issue #668): per-machine
    /// `plugin_list` probes, per-plugin capability documents and
    /// `plugin_call` results — all through the ADR-0011 boundary.
    plugins: PluginPanel,
    /// Whether the docked Plugins panel is visible (palette
    /// `panel-plugins` row / topbar toggle).
    plugin_panel_open: bool,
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
            settings: AppSettings::default(),
            settings_open: false,
            settings_section: SettingsSection::General,
            settings_focus: cx.focus_handle(),
            settings_editing: None,
            settings_draft: String::new(),
            dialog: None,
            dialog_focus: cx.focus_handle(),
            pending_refocus: false,
            worktrees: WorktreeIndex::new(),
            plugins: PluginPanel::new(),
            plugin_panel_open: false,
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

    /// Whether the settings modal is open (issue #657).
    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    /// Test hook: which overlay focus handle currently holds window
    /// focus (`settings`/`palette`/`goto`/`dialog`/`root`).
    pub fn focused_overlay(&self, window: &Window) -> &'static str {
        if self.settings_focus.is_focused(window) {
            "settings"
        } else if self.palette_focus.is_focused(window) {
            "palette"
        } else if self.goto_focus.is_focused(window) {
            "goto"
        } else if self.dialog_focus.is_focused(window) {
            "dialog"
        } else if self.root_focus.is_focused(window) {
            "root"
        } else {
            "other"
        }
    }

    /// Test hook: `true` when window focus sits on a mounted pane
    /// terminal (the `focusPaneTerminal` target).
    pub fn terminal_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(fh) = window.focused(cx) else {
            return false;
        };
        self.terminals
            .values()
            .any(|t| t.view.read(cx).focus_handle() == fh)
    }

    /// Active settings section.
    pub fn settings_section(&self) -> SettingsSection {
        self.settings_section
    }

    /// Current settings store — read-only (tests/diagnostics).
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// Open dialog kind id (`"confirm"`/`"rename"`) or `None`.
    pub fn dialog_kind(&self) -> Option<&'static str> {
        self.dialog.as_ref().map(DialogState::kind_id)
    }

    /// Whether a deferred pane-terminal refocus is armed (issue #657).
    pub fn pending_refocus(&self) -> bool {
        self.pending_refocus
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
        let (changed, inbound, rpc_results) = {
            let DataSource::Live(bridge) = &mut self.data else {
                return false;
            };
            let changed = bridge.poll();
            let inbound = bridge.drain_terminal_inbound();
            let rpc_results = bridge.drain_rpc_results();
            (changed, inbound, rpc_results)
        };
        let mut rpc_index_changed = false;
        let mut plugin_changed = false;
        for result in rpc_results {
            // Only `ok` results feed the worktree cache — failures are
            // already surfaced via `machine_errors` (non-git cwds are a
            // normal miss, matching the TS `.catch` parity).
            if result.ok {
                if let Some(payload) = &result.result {
                    rpc_index_changed |= self.worktrees.handle_result(&result.id, payload);
                }
            }
            // Plugin panel correlation (issue #668): `plg-` request ids
            // resolve probe/capability/call state; unknown ids are
            // ignored inside.
            plugin_changed |= self.plugins.handle_result(
                &result.id,
                result.ok,
                result.result.as_ref(),
                result.error.as_ref(),
            );
        }
        if changed || rpc_index_changed {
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
        changed || io_changed || plugin_changed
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
        // Settings apply (issue #657): font family/size/line-height,
        // scrollback cap and copy-on-select push live to every mounted
        // surface — the TS settings store notifies open panes the same
        // way (`onTerminalSettingsChange` subscribers).
        self.sync_terminal_settings(cx);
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

    /// Push the terminal settings section into every mounted surface —
    /// `set_font`, the scrollback line cap and the copy-on-select
    /// clipboard gate. Keyed per surface so unchanged settings cost a
    /// string compare, not engine calls (issue #657).
    fn sync_terminal_settings(&mut self, cx: &mut Context<Self>) {
        let t = self.settings.terminal.clone();
        // "" resolves the app monospace stack — `None` leaves the
        // surface's configured family (SurfaceConfig default).
        let family = if t.font_family.trim().is_empty() {
            None
        } else {
            Some(t.font_family.clone())
        };
        let scrollback = t.scrollback_lines.min(u32::MAX as u64) as u32;
        let copy = t.copy_on_select;
        for term in self.terminals.values_mut() {
            let key = format!(
                "{}|{}|{:?}|{}|{}",
                t.font_family,
                t.font_size.to_bits(),
                t.line_height.map(f64::to_bits),
                scrollback,
                copy
            );
            if term.settings_key.as_deref() == Some(key.as_str()) {
                continue;
            }
            let mut surface = term.surface.borrow_mut();
            // `Some(t.line_height)` — `None` inside means "auto"
            // (measure the font), matching the TS `lineHeight: null`.
            let font_ok = surface
                .set_font(family.clone(), Some(t.font_size), Some(t.line_height))
                .is_ok();
            let scroll_ok = surface.set_scrollback(scrollback).is_ok();
            drop(surface);
            if font_ok && scroll_ok {
                let _ = term.view.update(cx, |v, _| v.set_clipboard(copy));
                term.settings_key = Some(key);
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
                settings_key: None,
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
        self.sync_worktree_branches();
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
            self.worktrees.index(),
        );
    }

    /// `syncWorktreeBranches` — scan current snapshots and issue
    /// `worktree.list` RPCs for workspaces whose repo cache is stale or
    /// missing; the branch index rebuilds when the results land
    /// (`poll_bridge` → [`WorktreeIndex::handle_result`]). Cheap no-op
    /// while everything is fresh/in-flight, so it runs on every model
    /// rebuild.
    fn sync_worktree_branches(&mut self) {
        let snapshots = match &self.data {
            DataSource::Live(b) => &b.snapshots,
            DataSource::Fixture(f) => &f.snapshots,
        };
        match &self.data {
            DataSource::Live(bridge) => {
                self.worktrees.sync(snapshots, &mut |machine, params, id| {
                    let _ = bridge.rpc_with_id(machine, "worktree.list", params, id);
                });
            }
            DataSource::Fixture(_) => {
                self.worktrees.sync(snapshots, &mut |_, _, _| {});
            }
        }
    }

    /* ------------------- plugin panel (issue #668) --------------------- */

    /// Machine the plugin panel probes — the content machine when a
    /// workspace is shown, else the tracked selection (same rule as
    /// `palette_machine`; the TS surfaces take the routed machine).
    fn plugin_machine(&self) -> String {
        self.model
            .content
            .as_ref()
            .map(|c| c.machine.clone())
            .unwrap_or_else(|| self.selected_machine.clone())
    }

    /// Machine display label from the bridge's machine list.
    fn machine_label(&self, machine: &str) -> String {
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        machines
            .iter()
            .find(|m| m.id.as_deref() == Some(machine))
            .and_then(|m| m.label.clone())
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| machine.to_string())
    }

    /// The machine's reported herdr version (`MachineInfo.version`) —
    /// skew checks treat absent as unknown, never as compatible-by-
    /// default beyond `plugin_herdr_skew`'s own rule.
    fn machine_version(&self, machine: &str) -> Option<String> {
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        machines
            .iter()
            .find(|m| m.id.as_deref() == Some(machine))
            .and_then(|m| m.version.clone())
    }

    /// Route one plugin-panel client frame: live hosts go through the
    /// hub's codec-guarded `send_client_frame`; fixtures record the
    /// request for tests (`FixtureData::plugin_requests`).
    fn issue_plugin_frame(&mut self, frame: serde_json::Value) {
        match &mut self.data {
            DataSource::Live(bridge) => {
                let _ = bridge.send_client_frame(frame);
            }
            DataSource::Fixture(f) => f.plugin_requests.push(frame),
        }
    }

    /// Issue whatever the panel currently needs — a `plugin_list`
    /// probe for the shown machine. Runs every render; the panel's
    /// state machine makes it a cheap no-op while loading/ready.
    fn sync_plugins(&mut self) {
        if !self.plugin_panel_open {
            return;
        }
        let machine = self.plugin_machine();
        if !self.plugins.needs_probe(&machine) {
            return;
        }
        if let Some(frame) = self.plugins.begin_probe(&machine) {
            self.issue_plugin_frame(frame);
        }
    }

    /// Palette `panel-plugins` row + topbar toggle: open the docked
    /// panel and (re)probe when the shown machine has no result yet.
    pub fn open_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugin_panel_open = true;
        self.sync_plugins();
        cx.notify();
    }

    pub fn toggle_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugin_panel_open = !self.plugin_panel_open;
        if self.plugin_panel_open {
            self.sync_plugins();
        }
        cx.notify();
    }

    pub fn close_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugin_panel_open = false;
        cx.notify();
    }

    /// Panel refresh: reset the shown machine's probe and re-issue
    /// immediately (the bridge's 30 s discovery TTL still applies
    /// server-side — this is the user's explicit re-probe).
    pub fn refresh_plugins(&mut self, cx: &mut Context<Self>) {
        let machine = self.plugin_machine();
        self.plugins.reset_probe(&machine);
        self.sync_plugins();
        cx.notify();
    }

    /// Plugin row expand/collapse; expanding into an unfetched plugin
    /// issues the `capability` meta-command (`plugin_call`).
    pub fn toggle_plugin_expand(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        let machine = self.plugin_machine();
        if let Some(frame) = self.plugins.toggle_expand(&machine, &plugin_id) {
            self.issue_plugin_frame(frame);
        }
        cx.notify();
    }

    /// Run one advertised plugin command — `plugin_call` with no args.
    /// Commands needing arguments answer `usage`/contract errors,
    /// surfaced verbatim in the panel.
    pub fn run_plugin_command(&mut self, plugin_id: String, command: String, cx: &mut Context<Self>) {
        let machine = self.plugin_machine();
        if let Some(frame) = self.plugins.begin_call(&machine, &plugin_id, &command) {
            self.issue_plugin_frame(frame);
        }
        cx.notify();
    }

    /* -------- plugin panel test/diagnostic accessors (issue #668) ---- */

    /// Whether the docked Plugins panel is visible.
    pub fn plugin_panel_open(&self) -> bool {
        self.plugin_panel_open
    }

    /// Probe state kind for `machine` — `"idle"`/`"loading"`/
    /// `"ready"`/`"failed"` (tests assert degradation states).
    pub fn plugin_probe_kind(&self, machine: &str) -> &'static str {
        match self.plugins.probe(machine) {
            None | Some(ProbeState::Idle) => "idle",
            Some(ProbeState::Loading) => "loading",
            Some(ProbeState::Ready(_)) => "ready",
            Some(ProbeState::Failed { .. }) => "failed",
        }
    }

    /// Probed plugin entries for `machine` (empty unless ready).
    pub fn plugin_entries(&self, machine: &str) -> Vec<PluginEntry> {
        match self.plugins.probe(machine) {
            Some(ProbeState::Ready(entries)) => entries.clone(),
            _ => Vec::new(),
        }
    }

    /// The status verdict the panel renders for one plugin —
    /// disabled/platform/skew honesty (issue #668).
    pub fn plugin_verdict(&self, machine: &str, plugin_id: &str) -> Option<PluginVerdict> {
        let entry = self
            .plugin_entries(machine)
            .into_iter()
            .find(|e| e.plugin_id == plugin_id)?;
        let host_platform = (machine == LOCAL_MACHINE).then(|| plugins::local_platform_id());
        Some(plugins::plugin_verdict(
            &entry,
            self.machine_version(machine).as_deref(),
            host_platform,
        ))
    }

    /// Capability state kind for one plugin — `"none"`/`"loading"`/
    /// `"ready"`/`"failed"`.
    pub fn plugin_capability_kind(&self, machine: &str, plugin_id: &str) -> &'static str {
        match self.plugins.capability(machine, plugin_id) {
            None => "none",
            Some(CapabilityState::Loading) => "loading",
            Some(CapabilityState::Ready(_)) => "ready",
            Some(CapabilityState::Failed { .. }) => "failed",
        }
    }

    /// Command names the plugin's capability document advertises.
    pub fn plugin_commands(&self, machine: &str, plugin_id: &str) -> Vec<String> {
        match self.plugins.capability(machine, plugin_id) {
            Some(CapabilityState::Ready(info)) => info.commands.clone(),
            _ => Vec::new(),
        }
    }

    /// Call state kind for one (plugin, command) — `"none"`/`"running"`/
    /// `"finished"`/`"failed"`.
    pub fn plugin_call_kind(&self, machine: &str, plugin_id: &str, command: &str) -> &'static str {
        match self.plugins.call_state(machine, plugin_id, command) {
            None => "none",
            Some(CallState::Running) => "running",
            Some(CallState::Finished(_)) => "finished",
            Some(CallState::Failed { .. }) => "failed",
        }
    }

    /// Rendered result text for a settled call (success JSON or the
    /// contract `ok:false` error line).
    pub fn plugin_call_text(&self, machine: &str, plugin_id: &str, command: &str) -> Option<String> {
        match self.plugins.call_state(machine, plugin_id, command) {
            Some(CallState::Finished(out)) => Some(out.text.clone()),
            Some(CallState::Failed { code, message }) => Some(format!("{code}: {message}")),
            _ => None,
        }
    }

    /// Client frames the plugin panel issued (fixture mounts only —
    /// live hosts send through the hub). Tests assert the wire shape.
    pub fn plugin_requests(&self) -> Vec<serde_json::Value> {
        match &self.data {
            DataSource::Fixture(f) => f.plugin_requests.clone(),
            DataSource::Live(_) => Vec::new(),
        }
    }

    /// Feed one `rpc_result` into the plugin panel — the fixture/test
    /// counterpart of `BridgeHost`'s drained frames (issue #668).
    /// `result`/`error` mirror the `rpc_result` payload fields.
    pub fn inject_plugin_result(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<serde_json::Value>,
        error: Option<serde_json::Value>,
    ) {
        self.plugins
            .handle_result(id, ok, result.as_ref(), error.as_ref());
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
        let index = self.worktrees.index();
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
                entries.push((m, snap, index));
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
            self.refocus_top(window);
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
        self.refocus_top(window);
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
        // `focusPaneTerminal()` after every jump (GotoDialog.tsx) —
        // deferred like the palette `refocusPane` rows.
        self.pending_refocus = true;
        self.refocus_top(window);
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
            PaletteCommand::OpenSettings => self.open_settings(window, cx),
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
            PaletteCommand::OpenPlugins => self.open_plugins(cx),
        }
        self.rebuild_model();
        // `refocusPane` rows: the TS handler defers
        // `focusPaneTerminal()` via setTimeout(0) so the pushed
        // snapshot marks the new focused pane first — the render pass
        // retries until that pane's terminal is mounted (issue #657).
        if action.refocus_pane {
            self.pending_refocus = true;
        }
        self.refocus_top(window);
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
        if self.palette_open
            || self.goto_open
            || self.settings_open
            || self.dialog.is_some()
        {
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
            self.refocus_top(window);
            cx.notify();
            return;
        }
        let filtered = self.palette_filtered();
        let len = filtered.len();
        match ks.key.as_str() {
            "escape" => {
                self.palette_open = false;
                self.refocus_top(window);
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

    /* ------------------ settings modal + dialogs (#657) ----------------- */

    /// `navigate(settingsHash(null))` — open the settings modal on the
    /// default (General) section, like the palette "Open settings" row.
    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = true;
        self.settings_section = SettingsSection::General;
        self.settings_editing = None;
        let fh = self.settings_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // TS: the modal unmounts; an in-progress font edit is discarded
        // (the input's value only persists via onBlur/Enter commit).
        self.settings_open = false;
        self.settings_editing = None;
        self.refocus_top(window);
        cx.notify();
    }

    /// Focus the topmost open overlay — dialogs > palette > settings >
    /// go-to > shell root. Replaces the #645 two-overlay `refocus_root`
    /// now that settings and dialogs join the stack.
    fn refocus_top(&mut self, window: &mut Window) {
        let fh = if self.dialog.is_some() {
            self.dialog_focus.clone()
        } else if self.palette_open {
            self.palette_focus.clone()
        } else if self.settings_open {
            self.settings_focus.clone()
        } else if self.goto_open {
            self.goto_focus.clone()
        } else {
            self.root_focus.clone()
        };
        window.focus(&fh);
    }

    /// Commit the in-progress font-family edit — the `<Input>`'s
    /// onBlur/Enter path in SettingsModal (`setTerminalSettings`).
    fn commit_font_edit(&mut self, cx: &mut Context<Self>) {
        if self.settings_editing == Some(SettingsTextField::FontFamily) {
            let mut t = self.settings.terminal.clone();
            t.font_family = self.settings_draft.trim().to_string();
            self.settings.set_terminal(t);
        }
        self.settings_editing = None;
        cx.notify();
    }

    /* ------------------------- dialog flows ---------------------------- */

    /// `requestClose` in WorkspaceSidebar.tsx: with "Confirm before
    /// closing workspace" on and panes still present, open the confirm
    /// dialog; otherwise issue `workspace.close` directly. This is the
    /// host-side entry the (not yet ported) row context menu calls —
    /// exposed for tests/diagnostics like `inject_terminal_closed`.
    pub fn request_workspace_close(
        &mut self,
        machine: String,
        workspace_id: String,
        workspace_title: String,
        pane_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if dialogs::close_decision(self.settings.general.confirm_close_workspace, pane_count)
            == dialogs::CloseDecision::Ask
        {
            self.dialog = Some(DialogState::ConfirmCloseWorkspace {
                machine,
                workspace_id,
                title: workspace_title.clone(),
                pane_count,
            });
            let fh = self.dialog_focus.clone();
            window.focus(&fh);
            cx.notify();
            return;
        }
        self.bridge_rpc(
            &machine,
            "workspace.close",
            serde_json::json!({ "workspace_id": workspace_id }),
        );
    }

    /// Open the rename dialog — the `setRename({target, machine})`
    /// state in WorkspaceSidebar. `value` seeds from `label` exactly
    /// like `useEffect(() => setValue(target?.label))`.
    pub fn open_rename(
        &mut self,
        kind: RenameKind,
        id: String,
        label: String,
        machine: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialog = Some(DialogState::Rename {
            machine,
            target: RenameTarget {
                kind,
                id,
                label: label.clone(),
            },
            value: label,
        });
        let fh = self.dialog_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    fn cancel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.refocus_top(window);
        cx.notify();
    }

    /// Confirm/submit the open dialog — Enter key and the footer
    /// buttons share this path.
    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        match dialog {
            DialogState::ConfirmCloseWorkspace {
                machine,
                workspace_id,
                ..
            } => {
                self.bridge_rpc(
                    &machine,
                    "workspace.close",
                    serde_json::json!({ "workspace_id": workspace_id }),
                );
            }
            DialogState::Rename {
                machine,
                target,
                value,
            } => {
                // `submit()` — empty/whitespace label closes without RPC.
                if let Some((method, params)) = dialogs::rename_submit(&target, &value) {
                    self.bridge_rpc(&machine, &method, params);
                }
            }
        }
        self.dialog = None;
        self.refocus_top(window);
        cx.notify();
    }

    /// Settings modal keys — Esc closes (Base UI dialog dismissal),
    /// the font-family field takes text while editing, ⌘K still opens
    /// the palette (the chord is global in TS too).
    fn handle_settings_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        if shortcuts::palette_chord(&ks.key, &mods) {
            self.palette_open = true;
            self.palette_query.clear();
            self.palette_index = 0;
            let fh = self.palette_focus.clone();
            window.focus(&fh);
            cx.notify();
            return;
        }
        if ks.key == "escape" {
            self.close_settings(window, cx);
            return;
        }
        if self.settings_editing == Some(SettingsTextField::FontFamily) {
            match ks.key.as_str() {
                "enter" => {
                    self.commit_font_edit(cx);
                    return;
                }
                "backspace" => {
                    self.settings_draft.pop();
                    cx.notify();
                    return;
                }
                _ => {
                    if let Some(c) = &ks.key_char {
                        if !ks.modifiers.control && !ks.modifiers.platform {
                            self.settings_draft.push_str(c);
                            cx.notify();
                        }
                    }
                    return;
                }
            }
        }
        cx.notify();
    }

    /// Dialog keys — Esc cancels, Enter confirms/submits, text edits
    /// the rename value (the `<Input>` keydown contract).
    fn handle_dialog_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        if shortcuts::palette_chord(&ks.key, &mods) {
            self.palette_open = true;
            self.palette_query.clear();
            self.palette_index = 0;
            let fh = self.palette_focus.clone();
            window.focus(&fh);
            cx.notify();
            return;
        }
        match ks.key.as_str() {
            "escape" => self.cancel_dialog(window, cx),
            "enter" => self.confirm_dialog(window, cx),
            "backspace" => {
                if let Some(DialogState::Rename { value, .. }) = &mut self.dialog {
                    value.pop();
                    cx.notify();
                }
            }
            _ => {
                if let Some(c) = &ks.key_char {
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        if let Some(DialogState::Rename { value, .. }) = &mut self.dialog {
                            value.push_str(c);
                            cx.notify();
                        }
                    }
                }
            }
        }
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
        // Plugin panel probe sync (issue #668) — issues `plugin_list`
        // when the shown machine has no result yet; no-op otherwise.
        self.sync_plugins();
        // Deferred `focusPaneTerminal` — palette `refocusPane` rows and
        // go-to jumps land here once the focused pane's terminal is
        // mounted (issue #657).
        self.maybe_refocus_pane_terminal(window, cx);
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
        // Docked plugin panel (issue #668) — a right-hand column like
        // the TS ChatRightPanel, not a modal: terminal input and
        // scroll stay live while it is open.
        if self.plugin_panel_open {
            root = root.child(self.render_plugin_panel(&p, cx));
        }
        // Overlays mount last so they paint above the shell; later
        // children paint on top — dialog > palette > settings > go-to.
        if self.goto_open {
            root = root.child(self.render_goto_overlay(&p, cx));
        }
        if self.settings_open {
            root = root.child(self.render_settings_overlay(&p, cx));
        }
        if self.palette_open {
            root = root.child(self.render_palette_overlay(&p, cx));
        }
        if self.dialog.is_some() {
            root = root.child(self.render_dialog_overlay(&p, cx));
        }
        root
    }

}

impl AppView {
    /// The deferred `focusPaneTerminal` pass (issue #657): while
    /// `pending_refocus` is set, focus the mounted [`TerminalView`] of
    /// the canvas pane herdr currently marks focused. Retries each
    /// render until the pushed snapshot moves focus and the new pane's
    /// terminal mounts — the TS `setTimeout(0)` ordering made explicit.
    /// Clears without focusing when the focused pane cannot host a
    /// terminal (the TS `focusPaneTerminal` no-ops the same way).
    fn maybe_refocus_pane_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pending_refocus {
            return;
        }
        let target = self.model.content.as_ref().and_then(|content| {
            content
                .canvas
                .iter()
                .find(|pane| pane.focused)
                .map(|pane| (content.machine.clone(), pane.pane_id.clone(), pane))
        });
        let Some((machine, pane_id, pane)) = target else {
            self.pending_refocus = false;
            return;
        };
        let eligible =
            pane.terminal_state == PaneTerminalState::AttachPending && !pane.closed;
        let mounted = self
            .terminals
            .get(&terminal_key(&machine, &pane_id))
            .map(|t| t.view.read(cx).focus_handle());
        match (eligible, mounted) {
            (true, Some(fh)) => {
                self.pending_refocus = false;
                window.focus(&fh);
            }
            // Not mountable (no terminal / closed) — nothing to focus.
            (false, _) => self.pending_refocus = false,
            // Eligible but not mounted yet — keep pending; the next
            // render after the snapshot lands retries.
            (true, None) => {}
        }
    }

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
        // Plugins panel toggle (issue #668) — the docked right-panel
        // surface the palette's `panel-plugins` row also opens.
        topbar = topbar.child(
            Button::new("nav.plugins-toggle", "Plugins")
                .variant(if self.plugin_panel_open {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .size(ButtonSize::Sm)
                .selector("nav.plugins-toggle")
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.toggle_plugins(cx);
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
            // Modal backdrop: block mouse pass-through to the canvas
            // beneath (terminal pointer/focus) — GPUI hitboxes don't
            // occlude implicitly (issue #657).
            .occlude()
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
            // Modal backdrop: block mouse pass-through to the canvas
            // beneath (terminal pointer/focus) — GPUI hitboxes don't
            // occlude implicitly (issue #657).
            .occlude()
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

    /* ---------------------- plugin panel (#668) ------------------------ */

    /// Docked right-hand plugin panel — the GPUI counterpart of the TS
    /// `ChatRightPanel` plugin surfaces, generalized into one browser:
    /// the probed `plugin_list` for the shown machine with honest
    /// status verdicts (disabled / unsupported platform / version
    /// skew / probe failure) and `plugin_call` command invocation.
    /// Not a modal — the canvas and terminal input stay live.
    fn render_plugin_panel(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let machine = self.plugin_machine();
        let machine_label = self.machine_label(&machine);
        let probe = self
            .plugins
            .probe(&machine)
            .cloned()
            .unwrap_or(ProbeState::Idle);

        let header = div()
            .h(px(TOPBAR_HEIGHT))
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(12.0))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Plugins"),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(machine_label),
            )
            .child(div().flex_1())
            .child(
                Button::new("plugins.refresh", "Refresh")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .selector("plugins.refresh".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.refresh_plugins(cx);
                    }))
                    .render(p, false, false),
            )
            .child(
                Button::new("plugins.close", "×")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::IconSm)
                    .selector("plugins.close".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.close_plugins(cx);
                    }))
                    .render(p, false, false),
            );

        let mut body = div()
            .id("plugins.body")
            .debug_selector(|| "plugins.body".to_string())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0));

        match probe {
            ProbeState::Idle | ProbeState::Loading => {
                body = body.child(
                    div()
                        .py(px(24.0))
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(format!("Probing plugins on {machine}…")),
                );
            }
            ProbeState::Failed { code, message } => {
                // Honest probe failure — the bridge error verbatim,
                // with an explicit retry (never an empty list).
                body = body.child(
                    div()
                        .id("plugins.probe-error")
                        .debug_selector(|| "plugins.probe-error".to_string())
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(p.border)
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.destructive)
                                .child("Plugin probe failed"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground)
                                .child(format!("{code}: {message}")),
                        )
                        .child(
                            Button::new("plugins.retry", "Retry")
                                .variant(ButtonVariant::Outline)
                                .size(ButtonSize::Sm)
                                .selector("plugins.retry".to_string())
                                .on_click(cx.listener(|view, _ev, _win, cx| {
                                    view.refresh_plugins(cx);
                                }))
                                .render(p, false, false),
                        ),
                );
            }
            ProbeState::Ready(entries) => {
                if entries.is_empty() {
                    body = body.child(
                        div()
                            .py(px(24.0))
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child(format!("No plugins installed on {machine}.")),
                    );
                }
                for entry in &entries {
                    body = body.child(self.render_plugin_card(p, &machine, entry, cx));
                }
            }
        }

        div()
            .id("plugins.panel")
            .debug_selector(|| "plugins.panel".to_string())
            .w(px(400.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(p.background)
            .border_l_1()
            .border_color(p.border)
            .child(header)
            .child(body)
    }

    /// One probed plugin: name/version, status badges + honest detail,
    /// description, declared platforms, and the expandable command
    /// list fed by the plugin's own `capability` document.
    fn render_plugin_card(
        &self,
        p: &Palette,
        machine: &str,
        entry: &PluginEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let host_platform = (machine == LOCAL_MACHINE).then(|| plugins::local_platform_id());
        let verdict = plugins::plugin_verdict(
            entry,
            self.machine_version(machine).as_deref(),
            host_platform,
        );
        let expanded = self.plugins.is_expanded(machine, &entry.plugin_id);
        let usable = verdict.usable();

        let mut card = div()
            .id(SharedString::from(format!("plugins.plugin.{}", entry.plugin_id)))
            .debug_selector({
                let id = entry.plugin_id.clone();
                move || format!("plugins.plugin.{id}")
            })
            .rounded(px(8.0))
            .border_1()
            .border_color(p.border)
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0));

        // Title row: name, version, status badges.
        let mut title = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(entry.name.clone()),
            )
            .when(!entry.version.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("v{}", entry.version)),
                )
            });
        // Status badge wrapped in a debug-selector div — `Badge`
        // itself carries no selector hook.
        let badge = |suffix: &str, label: &'static str, variant: BadgeVariant| {
            let sel_name = format!("plugins.badge.{}.{}", entry.plugin_id, suffix);
            div().debug_selector(move || sel_name.clone()).child(
                Badge::new(
                    SharedString::from(format!("plugins.badge.{}.{}", entry.plugin_id, suffix)),
                    label,
                )
                .variant(variant)
                .size(ui_kit::primitives::BadgeSize::Sm)
                .render(p),
            )
        };
        match &verdict {
            PluginVerdict::Disabled => {
                title = title.child(badge("disabled", "disabled", BadgeVariant::Warning));
            }
            PluginVerdict::UnsupportedPlatform { .. } => {
                title = title.child(badge(
                    "platform",
                    "unsupported platform",
                    BadgeVariant::Error,
                ));
            }
            PluginVerdict::Incompatible { .. } => {
                title = title.child(badge("skew", "incompatible", BadgeVariant::Error));
            }
            PluginVerdict::Usable => {}
        }
        card = card.child(title);

        // Honest degradation detail (skew/platform wording verbatim).
        if let Some(detail) = verdict.detail() {
            if !matches!(verdict, PluginVerdict::Disabled) {
                card = card.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.destructive)
                        .child(detail),
                );
            }
        }

        if let Some(description) = &entry.description {
            card = card.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(description.clone()),
            );
        }

        // Declared metadata — plugin id + platforms as reported; the
        // platform verdict above only fires for the local machine.
        let mut meta = entry.plugin_id.clone();
        if let Some(platforms) = &entry.platforms {
            meta = format!("{meta} · platforms: {}", platforms.join(", "));
        }
        card = card.child(
            div()
                .text_size(px(10.0))
                .text_color(p.muted_foreground)
                .child(meta),
        );

        // Expand toggle → capability fetch on first expand.
        let plugin_id_for_click = entry.plugin_id.clone();
        card = card.child(
            div().child(
                Button::new(
                    SharedString::from(format!("plugins.expand.{}", entry.plugin_id)),
                    if expanded {
                        "Hide commands"
                    } else {
                        "Commands"
                    },
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!(
                    "plugins.expand.{}",
                    entry.plugin_id
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.toggle_plugin_expand(plugin_id_for_click.clone(), cx);
                }))
                .render(p, false, false),
            ),
        );

        if expanded {
            card = card.child(self.render_plugin_commands(p, machine, entry, usable, cx));
        }
        card
    }

    /// The expanded command section: capability fetch state, then one
    /// row per advertised command with a Run action and its latest
    /// result/error.
    fn render_plugin_commands(
        &self,
        p: &Palette,
        machine: &str,
        entry: &PluginEntry,
        usable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut section = div()
            .id(SharedString::from(format!(
                "plugins.commands.{}",
                entry.plugin_id
            )))
            .debug_selector({
                let id = entry.plugin_id.clone();
                move || format!("plugins.commands.{id}")
            })
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pl(px(4.0));
        match self.plugins.capability(machine, &entry.plugin_id) {
            None | Some(CapabilityState::Loading) => {
                section = section.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child("Loading commands…"),
                );
            }
            Some(CapabilityState::Failed { code, message }) => {
                section = section.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.destructive)
                        .child(format!("{code}: {message}")),
                );
            }
            Some(CapabilityState::Ready(info)) => {
                if !info.contract.is_empty() {
                    section = section.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(p.muted_foreground)
                            .child(format!("contract {}", info.contract)),
                    );
                }
                if info.commands.is_empty() {
                    section = section.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child("This plugin advertises no commands."),
                    );
                }
                for command in &info.commands {
                    section =
                        section.child(self.render_plugin_command(p, machine, entry, command, usable, cx));
                }
            }
        }
        section
    }

    /// One advertised command: name + Run button + the latest call
    /// state (running / result text / error — all verbatim).
    fn render_plugin_command(
        &self,
        p: &Palette,
        machine: &str,
        entry: &PluginEntry,
        command: &str,
        usable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state = self.plugins.call_state(machine, &entry.plugin_id, command);
        let plugin_id_for_click = entry.plugin_id.clone();
        let command_for_click = command.to_string();

        let mut row = div()
            .id(SharedString::from(format!(
                "plugins.command.{}.{}",
                entry.plugin_id, command
            )))
            .debug_selector({
                let pid = entry.plugin_id.clone();
                let cmd = command.to_string();
                move || format!("plugins.command.{pid}.{cmd}")
            })
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.0))
                            .child(command.to_string()),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("plugins.run.{}.{}", entry.plugin_id, command)),
                            "Run",
                        )
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .disabled(!usable)
                        .selector(SharedString::from(format!(
                            "plugins.run.{}.{}",
                            entry.plugin_id, command
                        )))
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            view.run_plugin_command(
                                plugin_id_for_click.clone(),
                                command_for_click.clone(),
                                cx,
                            );
                        }))
                        .render(p, false, false),
                    ),
            );

        match state {
            Some(CallState::Running) => {
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "plugins.result.{}.{}",
                            entry.plugin_id, command
                        )))
                        .debug_selector({
                            let pid = entry.plugin_id.clone();
                            let cmd = command.to_string();
                            move || format!("plugins.result.{pid}.{cmd}")
                        })
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child("running…"),
                );
            }
            Some(CallState::Finished(out)) => {
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "plugins.result.{}.{}",
                            entry.plugin_id, command
                        )))
                        .debug_selector({
                            let pid = entry.plugin_id.clone();
                            let cmd = command.to_string();
                            move || format!("plugins.result.{pid}.{cmd}")
                        })
                        .text_size(px(11.0))
                        .text_color(if out.ok {
                            p.muted_foreground
                        } else {
                            p.destructive
                        })
                        .child(out.text.clone()),
                );
            }
            Some(CallState::Failed { code, message }) => {
                row = row.child(
                    div()
                        .id(SharedString::from(format!(
                            "plugins.result.{}.{}",
                            entry.plugin_id, command
                        )))
                        .debug_selector({
                            let pid = entry.plugin_id.clone();
                            let cmd = command.to_string();
                            move || format!("plugins.result.{pid}.{cmd}")
                        })
                        .text_size(px(11.0))
                        .text_color(p.destructive)
                        .child(format!("{code}: {message}")),
                );
            }
            None => {}
        }
        row
    }

    /* ---------------------- settings modal (#657) ----------------------- */

    /// Settings surface — `SettingsModal.tsx` structure: large modal,
    /// left section nav, grouped setting rows. Sections mirror the TS
    /// `SECTIONS` order; rows that have no GPUI-host counterpart
    /// (launch-at-login desktop IPC, Ghostty theme sync, machine
    /// add/edit, motion diagnostics) render honest unavailable states
    /// instead of dead controls. Selectors use the `settings.*`
    /// vocabulary for conformance reuse.
    fn render_settings_overlay(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut nav = div()
            .id("settings.nav")
            .debug_selector(|| "settings.nav".to_string())
            .w(px(200.0))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .p(px(8.0))
            .border_r_1()
            .border_color(p.border)
            .overflow_y_scroll();
        for section in SettingsSection::ALL {
            let active = section == self.settings_section;
            let sec = section;
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("settings.nav.{}", section.label().to_lowercase())))
                    .debug_selector({
                        let label = section.label().to_lowercase();
                        move || format!("settings.nav.{label}")
                    })
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .when(active, |el| el.bg(p.accent))
                    .hover(move |st| st.bg(p.accent))
                    .child(section.label())
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.settings_section = sec;
                        view.settings_editing = None;
                        cx.notify();
                    })),
            );
        }

        // Header: section title + restore-defaults (TS `hasChanges`
        // gate — enabled only while a setting differs from defaults).
        let can_restore = self
            .settings
            .differs_from_defaults(matches!(self.appearance, AppearanceMode::System));
        let mut header = div()
            .h(px(52.0))
            .flex()
            .items_center()
            .justify_between()
            .px(px(16.0))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.settings_section.label()),
            );
        header = header.child(
            Button::new("settings.restore", "Restore app defaults")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .disabled(!can_restore)
                .selector("settings.restore".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.settings.restore_defaults();
                    view.appearance = AppearanceMode::System;
                    cx.notify();
                }))
                .render(p, false, false),
        );

        let content = div()
            .id("settings.content")
            .debug_selector(|| "settings.content".to_string())
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(16.0))
            .py(px(16.0))
            .flex()
            .flex_col()
            .gap(px(24.0))
            .child(self.settings_section_body(p, cx));

        let panel = div()
            .id("settings.dialog")
            .debug_selector(|| "settings.dialog".to_string())
            .track_focus(&self.settings_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_settings_key(event, window, cx);
            }))
            .w(px(760.0))
            .h(px(540.0))
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_row()
                    .child(nav)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(header)
                            .child(content),
                    ),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000066))
            // Same modal occlusion as the palette backdrop.
            .occlude()
            .child(panel)
    }

    /// The scrollable body of the active settings section — one arm
    /// per `SettingsSection`, mirroring `SectionPage` in the TS modal.
    fn settings_section_body(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        match self.settings_section {
            SettingsSection::General => div().child(self.settings_general(p, cx)),
            SettingsSection::Appearance => div().child(self.settings_appearance(p, cx)),
            SettingsSection::Connections => div().child(self.settings_connections(p, cx)),
            SettingsSection::Terminal => div().child(self.settings_terminal(p, cx)),
            SettingsSection::Diagnostics => div().child(self.settings_diagnostics(p, cx)),
            SettingsSection::About => div().child(self.settings_about(p, cx)),
        }
    }

    /// `SettingsSection title="Application"/"Notifications"` rows for
    /// the General section.
    fn settings_general(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div().flex().flex_col().gap(px(24.0));

        let mut app = self.settings_group(p, "Application");
        app = app.child(self.settings_row(
            p,
            "setting-launch-at-login",
            "Launch at login",
            "Not available in the GPUI host — launch-at-login lives in the desktop app (OS login items).",
            self.settings_disabled_toggle(p, "settings.login-at-login"),
        ));
        let confirm = self.settings.general.confirm_close_workspace;
        app = app.child(self.settings_row(
            p,
            "setting-confirm-close",
            "Confirm before closing workspace",
            "Ask before closing a workspace that still has panes.",
            self.settings_toggle(p, "settings.confirm-close", confirm, cx.listener(
                |view, _ev, _win, cx| {
                    let mut g = view.settings.general.clone();
                    g.confirm_close_workspace = !g.confirm_close_workspace;
                    view.settings.set_general(g);
                    cx.notify();
                },
            )),
        ));
        page = page.child(app);

        let mut notif = self.settings_group(p, "Notifications");
        notif = notif.child(self.settings_row(
            p,
            "setting-notification-position",
            "Notification position",
            "Where in-app notices stack. Top positions stay clear of the window titlebar.",
            self.settings_position_picker(p, cx),
        ));
        page.child(notif)
    }

    /// Appearance section — theme mode tiles (wired to the in-memory
    /// `appearance` override) + the honest Ghostty-sync unavailable row.
    fn settings_appearance(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut page = div().flex().flex_col().gap(px(24.0));

        let mut theme = div()
            .id("setting-theme-mode")
            .debug_selector(|| "setting-theme-mode".to_string())
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .px(px(12.0))
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Theme"),
            );
        let mut tiles = div().flex().gap(px(8.0)).px(px(12.0));
        for mode in [
            AppearanceMode::Dark,
            AppearanceMode::Light,
            AppearanceMode::System,
        ] {
            let active = self.appearance == mode;
            let m = mode;
            tiles = tiles.child(
                Button::new(
                    SharedString::from(format!("settings.theme.{}", mode.label().to_lowercase())),
                    mode.label(),
                )
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Sm)
                .pressed(active)
                .selector(SharedString::from(format!(
                    "settings.theme.{}",
                    mode.label().to_lowercase()
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.appearance = m;
                    cx.notify();
                }))
                .render(p, false, false),
            );
        }
        theme = theme.child(tiles);
        page = page.child(theme);

        let mut term = self.settings_group(p, "Terminal");
        term = term.child(self.settings_row(
            p,
            "setting-ghostty-sync",
            "Ghostty theme sync",
            "Not applicable in the GPUI host — there is no Ghostty theme integration; interface and terminal colors follow the app palette and theme mode.",
            self.settings_disabled_toggle(p, "settings.ghostty-sync"),
        ));
        page.child(term)
    }

    /// Connections section — the machine list is real model data; the
    /// add/edit dialog (`MachineDialog`) is a documented remainder, so
    /// no dead "Add machine" control is rendered.
    fn settings_connections(&self, p: &Palette, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut group = self.settings_group(p, "Machines");
        group = group.child(
            div()
                .px(px(12.0))
                .pb(px(8.0))
                .text_size(px(12.0))
                .text_color(p.muted_foreground)
                .child("SSH endpoints and the local session herdr-t3 can attach to. Machine add/edit is not yet ported to the GPUI host."),
        );
        if self.model.sidebar.is_empty() {
            group = group.child(
                div()
                    .px(px(12.0))
                    .pb(px(12.0))
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("No machines configured yet."),
            );
        }
        for g in &self.model.sidebar {
            let m = &g.machine;
            group = group.child(
                div()
                    .id(SharedString::from(format!("settings.machine.{}", m.id)))
                    .debug_selector({
                        let id = m.id.clone();
                        move || format!("settings.machine.{id}")
                    })
                    .mx(px(8.0))
                    .mb(px(4.0))
                    .px(px(8.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(m.label.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(format!("{} · {}", m.kind, m.id)),
                            ),
                    )
                    .child(
                        Badge::new(
                            SharedString::from(format!("settings.machine.status.{}", m.id)),
                            status_label(Some(&m.status)),
                        )
                        .variant(badge_variant(m.tone))
                        .size(ui_kit::primitives::BadgeSize::Sm)
                        .render(p),
                    ),
            );
        }
        div().flex().flex_col().gap(px(24.0)).child(group)
    }

    /// Terminal section — font family (text), font size / scrollback
    /// (steppers), line height + copy-on-select (option/toggle
    /// controls). All apply live via `sync_terminal_settings`.
    fn settings_terminal(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let t = &self.settings.terminal;
        let mut group = self.settings_group(p, "Terminal");

        // Font — the only free-text field; click focuses editing,
        // Enter commits, Escape closes the modal (TS input contract).
        let editing = self.settings_editing == Some(SettingsTextField::FontFamily);
        let font_value = if editing {
            self.settings_draft.clone()
        } else {
            t.font_family.clone()
        };
        group = group.child(self.settings_row(
            p,
            "setting-font",
            "Font",
            "Terminal font family; empty uses the app monospace stack.",
            Input::new("settings.font-family")
                .value(font_value)
                .placeholder("SF Mono, Menlo, monospace")
                .focused(editing)
                .render(p)
                .debug_selector(|| "settings.font-family".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.settings_editing = Some(SettingsTextField::FontFamily);
                    view.settings_draft = view.settings.terminal.font_family.clone();
                    cx.notify();
                })),
        ));

        // Font size — number input → −/+ stepper (0.5 step, 8–32 clamp).
        let size = t.font_size;
        group = group.child(self.settings_row(
            p,
            "setting-font-size",
            "Font size",
            "Base terminal size in pixels.",
            self.settings_stepper(
                p,
                "settings.font-size",
                format!("{size}"),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.font_size = (term.font_size - 0.5).max(8.0);
                    view.settings.set_terminal(term);
                    cx.notify();
                }),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.font_size = (term.font_size + 0.5).min(32.0);
                    view.settings.set_terminal(term);
                    cx.notify();
                }),
            ),
        ));

        // Line height — Select → option buttons (Auto / 1.15 / 1.3 / 1.5).
        let lh = t.line_height;
        let mut lh_row = div().flex().gap(px(4.0));
        for (label, value) in [
            ("Auto", None),
            ("1.15×", Some(1.15)),
            ("1.3×", Some(1.3)),
            ("1.5×", Some(1.5)),
        ] {
            let active = lh == value;
            let v = value;
            let lid = format!("settings.line-height.{}", label.replace(['×', '.'], ""));
            lh_row = lh_row.child(
                Button::new(SharedString::from(lid.clone()), label)
                    .variant(if active {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Xs)
                    .pressed(active)
                    .selector(lid)
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        let mut term = view.settings.terminal.clone();
                        term.line_height = v;
                        view.settings.set_terminal(term);
                        cx.notify();
                    }))
                    .render(p, false, false),
            );
        }
        group = group.child(self.settings_row(
            p,
            "setting-line-height",
            "Line height",
            "Cell height as a multiple of the font size.",
            lh_row,
        ));

        // Scrollback lines — stepper, 100–100_000, 500 step.
        let sb = t.scrollback_lines;
        group = group.child(self.settings_row(
            p,
            "setting-scrollback",
            "Scrollback lines",
            "Lines of history kept per pane; applies to open panes immediately.",
            self.settings_stepper(
                p,
                "settings.scrollback",
                sb.to_string(),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.scrollback_lines = term.scrollback_lines.saturating_sub(500).max(100);
                    view.settings.set_terminal(term);
                    cx.notify();
                }),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.scrollback_lines = (term.scrollback_lines + 500).min(100_000);
                    view.settings.set_terminal(term);
                    cx.notify();
                }),
            ),
        ));

        let copy = t.copy_on_select;
        group = group.child(self.settings_row(
            p,
            "setting-copy-on-select",
            "Copy on select",
            "Copy a finished text selection to the clipboard automatically. Applies to open panes immediately.",
            self.settings_toggle(p, "settings.copy-on-select", copy, cx.listener(
                |view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.copy_on_select = !term.copy_on_select;
                    view.settings.set_terminal(term);
                    cx.notify();
                },
            )),
        ));

        div().flex().flex_col().gap(px(24.0)).child(group)
    }

    /// Diagnostics section — real bridge/model state; rows the GPUI
    /// host cannot measure (herdr health endpoint, WASM engine probe,
    /// motion-visibility report) are either mapped to honest
    /// equivalents or omitted (documented in the PR).
    fn settings_diagnostics(&self, p: &Palette, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut group = self.settings_group(p, "Diagnostics");

        // Bridge — connection state derived from the shell model.
        let (bridge_label, bridge_tone) = if self.model.connected {
            ("Connected", StatusTone::Success)
        } else if !self.model.pending_machines.is_empty()
            || !self.model.errors.is_empty()
        {
            ("Unavailable", StatusTone::Error)
        } else {
            ("Connecting", StatusTone::Warning)
        };
        group = group.child(self.settings_row(
            p,
            "setting-bridge",
            "Bridge",
            "herdr RPC connection state.",
            Badge::new("settings.bridge.status", bridge_label)
                .variant(badge_variant(bridge_tone))
                .size(ui_kit::primitives::BadgeSize::Sm)
                .render(p),
        ));

        // Herdr — the selected machine's delivered session state (the
        // TS health endpoint has no GPUI equivalent; snapshot presence
        // is the honest signal).
        let machine = self
            .model
            .content_machine
            .clone()
            .unwrap_or_else(|| self.selected_machine.clone());
        let machine_row = self
            .model
            .sidebar
            .iter()
            .find(|g| g.machine.id == machine);
        let (herdr_label, herdr_tone, herdr_desc) = match machine_row {
            Some(g) if g.machine.has_snapshot => (
                status_label(Some(&g.machine.status)),
                g.machine.tone,
                "Selected machine session state.".to_string(),
            ),
            Some(g) => (
                status_label(Some(&g.machine.status)),
                g.machine.tone,
                format!("{} — {}", g.machine.label, g.machine.error.clone().unwrap_or_else(|| "no snapshot yet".into())),
            ),
            None => ("unknown".to_string(), StatusTone::Neutral, "No machine selected.".to_string()),
        };
        group = group.child(self.settings_row(
            p,
            "setting-herdr",
            "Herdr",
            &herdr_desc,
            Badge::new("settings.herdr.status", herdr_label)
                .variant(badge_variant(herdr_tone))
                .size(ui_kit::primitives::BadgeSize::Sm)
                .render(p),
        ));

        // Terminal engine — libghostty-vt is compiled in natively
        // (ADR-0007); "Ready" is honest whenever the host runs.
        group = group.child(self.settings_row(
            p,
            "setting-engine",
            "Terminal engine",
            "libghostty-vt native terminal core (not the WASM build).",
            Badge::new("settings.engine.status", "Ready")
                .variant(BadgeVariant::Success)
                .size(ui_kit::primitives::BadgeSize::Sm)
                .render(p),
        ));

        group = group.child(self.settings_row(
            p,
            "setting-app-version",
            "App version",
            "Build identity for support.",
            div()
                .font_family("Menlo")
                .text_size(px(12.0))
                .text_color(p.muted_foreground)
                .child(env!("CARGO_PKG_VERSION").to_string()),
        ));

        div().flex().flex_col().gap(px(24.0)).child(group)
    }

    /// About section — credits mirror the TS rows with herdr-t3 naming.
    fn settings_about(&self, p: &Palette, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut group = self.settings_group(p, "About");
        group = group.child(self.settings_row(
            p,
            "setting-about-app",
            "herdr-t3",
            "A personal GUI client for herdr.",
            div()
                .font_family("Menlo")
                .text_size(px(12.0))
                .text_color(p.muted_foreground)
                .child(env!("CARGO_PKG_VERSION").to_string()),
        ));
        group = group.child(self.settings_row_static(
            p,
            "setting-design-system",
            "Design system",
            "UI primitives and tokens from T3 Code (MIT).",
            "T3 Code",
        ));
        group = group.child(self.settings_row_static(
            p,
            "setting-terminal-engine",
            "Terminal engine",
            "libghostty-vt (MIT).",
            "Ghostty",
        ));
        group = group.child(self.settings_row_static(
            p,
            "setting-license",
            "License",
            "herdr-t3 is MIT licensed; third-party notices are in THIRD_PARTY_NOTICES.md.",
            "MIT",
        ));
        div().flex().flex_col().gap(px(24.0)).child(group)
    }

    /* ------------------------- settings controls ------------------------ */

    /// `SettingsSection` card — the bordered group container the TS
    /// modal wraps each titled block of rows in.
    fn settings_group(&self, p: &Palette, title: &str) -> Div {
        div()
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .px(px(12.0))
                    .pt(px(12.0))
                    .pb(px(4.0))
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
    }

    /// One `SettingsRow`: label + description left, control right.
    fn settings_row(
        &self,
        p: &Palette,
        anchor: &str,
        label: &str,
        description: &str,
        control: impl IntoElement,
    ) -> Stateful<Div> {
        div()
            .id(SharedString::from(format!("settings.row.{anchor}")))
            .debug_selector({
                let a = anchor.to_string();
                move || format!("settings.row.{a}")
            })
            .mx(px(4.0))
            .px(px(8.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(16.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("settings.label.{anchor}")))
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(label.to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child(description.to_string()),
                    ),
            )
            .child(div().flex_shrink_0().child(control))
    }

    /// Read-only value row (About section) — text instead of a control.
    fn settings_row_static(
        &self,
        p: &Palette,
        anchor: &str,
        label: &str,
        description: &str,
        value: &str,
    ) -> Stateful<Div> {
        self.settings_row(
            p,
            anchor,
            label,
            description,
            div()
                .text_size(px(13.0))
                .text_color(p.muted_foreground)
                .child(value.to_string()),
        )
    }

    /// The TS `Switch` — a pill track + knob, token colors only.
    /// `on_click` receives the same payload shape `div().on_click`
    /// takes, so callers pass `cx.listener(...)` closures.
    fn settings_toggle(
        &self,
        p: &Palette,
        id: &str,
        checked: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Stateful<Div> {
        div()
            .id(SharedString::from(id.to_string()))
            .debug_selector({
                let i = id.to_string();
                move || format!("settings.toggle.{i}")
            })
            .w(px(36.0))
            .h(px(20.0))
            .rounded_full()
            .flex()
            .items_center()
            .px(px(2.0))
            .cursor_pointer()
            .bg(if checked { p.primary } else { p.input })
            .when(checked, |el| el.justify_end())
            .child(
                div()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded_full()
                    .bg(if checked { p.primary_foreground } else { p.muted_foreground }),
            )
            .on_click(move |ev, window, cx| on_click(ev, window, cx))
    }

    /// Dimmed, non-interactive switch — rows whose backing service is
    /// not in the GPUI host (launch-at-login, Ghostty theme sync).
    fn settings_disabled_toggle(&self, p: &Palette, id: &str) -> Stateful<Div> {
        div()
            .id(SharedString::from(id.to_string()))
            .debug_selector({
                let i = id.to_string();
                move || format!("settings.toggle.{i}")
            })
            .w(px(36.0))
            .h(px(20.0))
            .rounded_full()
            .flex()
            .items_center()
            .px(px(2.0))
            .bg(p.input)
            .opacity(0.5)
            .child(
                div()
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded_full()
                    .bg(p.muted_foreground),
            )
    }

    /// −/value/+ stepper for numeric settings rows.
    fn settings_stepper(
        &self,
        p: &Palette,
        id: &str,
        value: String,
        minus: impl Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
        plus: impl Fn(&ClickEvent, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Stateful<Div> {
        div()
            .id(SharedString::from(format!("{id}.stepper")))
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                Button::new(SharedString::from(format!("{id}.minus")), "−")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Xs)
                    .selector(SharedString::from(format!("{id}.minus")))
                    .on_click(move |ev, window, cx| minus(ev, window, cx))
                    .render(p, false, false),
            )
            .child(
                div()
                    .w(px(56.0))
                    .text_size(px(13.0))
                    .text_color(p.foreground)
                    .text_center()
                    .child(value),
            )
            .child(
                Button::new(SharedString::from(format!("{id}.plus")), "+")
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Xs)
                    .selector(SharedString::from(format!("{id}.plus")))
                    .on_click(move |ev, window, cx| plus(ev, window, cx))
                    .render(p, false, false),
            )
    }

    /// Six-option picker for `NotificationPosition` — the TS `Select`
    /// rendered as a wrapped option row (same value vocabulary).
    fn settings_position_picker(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut row = div()
            .id("settings.notification-position")
            .debug_selector(|| "settings.notification-position".to_string())
            .w(px(220.0))
            .flex()
            .flex_wrap()
            .gap(px(4.0))
            .justify_end();
        for pos in NotificationPosition::ALL {
            let active = self.settings.notifications.position == pos;
            let pid = format!("settings.position.{}", pos.as_str());
            row = row.child(
                Button::new(SharedString::from(pid.clone()), pos.label())
                    .variant(if active {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::GhostMuted
                    })
                    .size(ButtonSize::Xs)
                    .pressed(active)
                    .selector(pid)
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        let mut n = view.settings.notifications.clone();
                        n.position = pos;
                        view.settings.set_notifications(n);
                        cx.notify();
                    }))
                    .render(p, false, false),
            );
        }
        row
    }

    /* ------------------------- modal dialogs (#657) --------------------- */

    /// Shared dialog chrome — backdrop + centered panel + header +
    /// body + footer, the `DialogContent`/`DialogHeader`/`DialogFooter`
    /// roles from `src/components/ui/dialog.tsx`.
    fn render_dialog_frame(
        &self,
        p: &Palette,
        id: &str,
        title: &str,
        description: Option<String>,
        body_el: impl IntoElement,
        footer: impl IntoElement,
    ) -> impl IntoElement {
        let panel = div()
            .id(SharedString::from(format!("{id}.panel")))
            .debug_selector({
                let i = id.to_string();
                move || format!("{i}.panel")
            })
            .w(px(420.0))
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .child(
                div()
                    .px(px(20.0))
                    .pt(px(20.0))
                    .pb(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id(SharedString::from(format!("{id}.title")))
                            .debug_selector({
                                let i = id.to_string();
                                move || format!("{i}.title")
                            })
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title.to_string()),
                    )
                    .when_some(description, |el, d| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("{id}.description")))
                                .debug_selector({
                                    let i = id.to_string();
                                    move || format!("{i}.description")
                                })
                                .text_size(px(13.0))
                                .text_color(p.muted_foreground)
                                .child(d),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}.body")))
                    .debug_selector({
                        let i = id.to_string();
                        move || format!("{i}.body")
                    })
                    .px(px(20.0))
                    .pb(px(12.0))
                    .child(body_el),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}.footer")))
                    .debug_selector({
                        let i = id.to_string();
                        move || format!("{i}.footer")
                    })
                    .h(px(52.0))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .px(px(20.0))
                    .border_t_1()
                    .border_color(p.border)
                    .child(footer),
            );

        div()
            .id(SharedString::from(format!("{id}.overlay")))
            .debug_selector({
                let i = id.to_string();
                move || format!("{i}.overlay")
            })
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000066))
            // Same modal occlusion as the other overlays.
            .occlude()
            .child(panel)
    }

    /// The open modal dialog — confirm-close-workspace or rename.
    /// Selectors: `dialog.confirm.*` / `dialog.rename.*`.
    fn render_dialog_overlay(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(dialog) = self.dialog.clone() else {
            return div().id("dialog.inactive");
        };
        match dialog {
            DialogState::ConfirmCloseWorkspace {
                title,
                pane_count,
                ..
            } => {
                let panes = if pane_count == 1 { "pane" } else { "panes" };
                let description = format!(
                    "“{title}” still has {pane_count} {panes}. Closing it ends those sessions on the machine."
                );
                let footer = div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        Button::new("dialog.confirm.cancel", "Cancel")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .selector("dialog.confirm.cancel".to_string())
                            .on_click(cx.listener(|view, _ev, window, cx| {
                                view.cancel_dialog(window, cx);
                            }))
                            .render(p, false, false),
                    )
                    .child(
                        Button::new("dialog.confirm.close", "Close workspace")
                            .variant(ButtonVariant::Destructive)
                            .size(ButtonSize::Sm)
                            .selector("dialog.confirm.close".to_string())
                            .on_click(cx.listener(|view, _ev, window, cx| {
                                view.confirm_dialog(window, cx);
                            }))
                            .render(p, false, false),
                    );
                div()
                    .id("dialog.confirm")
                    .debug_selector(|| "dialog.confirm".to_string())
                    .track_focus(&self.dialog_focus)
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_dialog_key(event, window, cx);
                    }))
                    .size_full()
                    .child(self.render_dialog_frame(
                        p,
                        "dialog.confirm",
                        "Close workspace",
                        Some(description),
                        div(),
                        footer,
                    ))
            }
            DialogState::Rename {
                target, value, ..
            } => {
                let kind = target.kind.noun();
                let footer = div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        Button::new("dialog.rename.cancel", "Cancel")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .selector("dialog.rename.cancel".to_string())
                            .on_click(cx.listener(|view, _ev, window, cx| {
                                view.cancel_dialog(window, cx);
                            }))
                            .render(p, false, false),
                    )
                    .child(
                        Button::new("dialog.rename.submit", "Rename")
                            .variant(ButtonVariant::Default)
                            .size(ButtonSize::Sm)
                            .selector("dialog.rename.submit".to_string())
                            .on_click(cx.listener(|view, _ev, window, cx| {
                                view.confirm_dialog(window, cx);
                            }))
                            .render(p, false, false),
                    );
                div()
                    .id("dialog.rename")
                    .debug_selector(|| "dialog.rename".to_string())
                    .track_focus(&self.dialog_focus)
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_dialog_key(event, window, cx);
                    }))
                    .size_full()
                    .child(self.render_dialog_frame(
                        p,
                        "dialog.rename",
                        &format!("Rename {kind}"),
                        Some(format!("Shown in the {kind} list and tab strip.")),
                        Input::new("dialog.rename.input")
                            .value(value)
                            .focused(true)
                            .render(p)
                            .debug_selector(|| "dialog.rename.input".to_string()),
                        footer,
                    ))
            }
        }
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

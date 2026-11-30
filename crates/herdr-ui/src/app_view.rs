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
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, px, App, ClickEvent, Context, CursorStyle, Div, DragMoveEvent, Entity, FocusHandle, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, Point, Pixels, Render, ScrollHandle, ScrollWheelEvent,
    SharedString, Stateful, StatefulInteractiveElement, Subscription, Window, WindowAppearance,
};
use herdr_bridge::egress::ScrollInfo;
use protocol_codec::{MachineInfo, SessionSnapshot};
use serde_json::Value;
use state_projections::{
    build_goto_rows, filter_goto_rows, AgentSection, GotoRow, PaneFrameEmphasis,
};
use terminal_render::memory_host::{MemoryHost, MemoryHostEvent};
use terminal_surface::{HostScrollInfo, LinkRegion};
use terminal_view::TerminalView;
use ui_kit::{
    primitives::{
        Badge, BadgeSize, BadgeVariant, Button, ButtonSize, ButtonVariant, Input, Kbd, MenuItem,
        Separator,
    },
    tokens::{self, Palette},
};

use crate::agent_identity;
use crate::bridge_host::{BridgeHost, TerminalInbound, LOCAL_MACHINE};
use crate::cards;
use crate::context_menu::{self, ContextMenuAction, ContextMenuItem};
use crate::conversations::{self, ConversationsDialog, ConversationsStore};
use crate::handoffs::{self, HandoffDialog, HandoffStore};
use crate::usage::{self, UsageDialog, UsageStore};
use crate::dialogs::{
    self, DialogState, GitCapState, GitCompareState, GitDiffState, GitFilesState, GitPrListState,
    GitPrStatusState, GitPrViewState, GitRemoteState, GitSection, GitSyncSection, MachineAction,
    MachineDialogMode, PaneCopyDialog, RenameKind, RenameTarget,
};
use crate::drag::{self, DragGhost, DropSide, PaneDrag, SidebarResize, TabDrag, WorkspaceDrag};
use crate::forensics::{self, Forensics};
use crate::git::{self, GitStatusState};
use crate::model::{
    agent_shelf_default_expanded, agent_shelf_initial_limit, agent_shelf_page,
    agent_shelf_uncapped, build_shell_model, resolve_canvas_session, shelf_rows, status_label,
    status_tone, AgentRow, AgentShelf, CanvasPane, CanvasSessionInput, CanvasSessionState,
    PaneTerminalState, ShellModel, StatusTone,
};
use crate::notices::{AttentionTracker, Notice, NoticeKind, NoticeStore};
use crate::palette::{self, AppearanceMode, PaletteAction, PaletteCommand};
use crate::pane_terminal::{
    create_terminal_view, pane_client_id, surface_colors, AppliedSettings,
    BELL_VISIBLE_MS, LinkProbe, PaneIo, PaneLink, PaneTerminal, LINK_ACTIVATE_PREFIX,
    LINK_RESOLVE_PREFIX,
};
use crate::persist;
use crate::plugins::{
    self, CallState, CapabilityState, PluginEntry, PluginPanel, PluginVerdict, ProbeState,
};
use crate::report_copy::{self, ScrollbackInput};
use crate::settings::{
    setting_search_results, settings_sections_matching, AppSettings, NotificationPosition,
    SettingSearchEntry, SettingsSection, SettingsTextField,
};
use crate::shortcuts::{self, Mods};
use crate::startup;
use crate::worktrees::{self, WorktreeIndex};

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
    /// Explicit persistence opt-in for fixture mounts — `None` (the
    /// default) keeps tests hermetic: only `DataSource::Live` resolves
    /// the platform config dir, so headless tests never read or write
    /// the developer's real `ui-state.json`.
    pub persist_dir: Option<std::path::PathBuf>,
    /// Client frames the plugin panel issued (`plugin_list` /
    /// `plugin_call`, issue #668) — fixture mounts record them here
    /// instead of sending them to a hub; tests answer through
    /// [`AppView::inject_plugin_result`].
    pub plugin_requests: Vec<serde_json::Value>,
    /// Mutating RPC invocations the shell chrome issued through
    /// [`AppView::bridge_rpc`] (`tab.close`, `tab.create`,
    /// `workspace.close`, …) — fixture mounts record them here so
    /// headless tests can assert the wire params; live hosts send
    /// through the hub and leave this empty.
    pub rpc_requests: Vec<serde_json::Value>,
    /// Uncorrelated client frames the shell chrome issued through
    /// [`AppView::machine_frame`] (`machine_connect`/
    /// `machine_disconnect`/`machine_update`, issue #748) — same
    /// fixture-recording contract as `rpc_requests`.
    pub client_frames: Vec<serde_json::Value>,
}

/// Where shell data comes from.
pub enum DataSource {
    /// Live `SessionHub` against the local herdr socket.
    Live(BridgeHost),
    /// Static/fixture data (tests, screenshots).
    Fixture(FixtureData),
}

/// Per-pane find-bar state (issue #750) — the TS `searchOpen` +
/// `searchNeedle` + `matchCount` triple, bound to one mounted
/// terminal at a time.
#[derive(Clone)]
struct FindBar {
    /// `terminal_key(machine, pane_id)` of the pane owning the bar.
    pane: String,
    /// The query text — edited by [`AppView::handle_find_key`] with
    /// the same append/backspace convention as the palette and
    /// dialogs (the ui-kit `Input` is the visual contract only).
    query: String,
    /// Match count reported by the engine search — the TS
    /// `surface.search(needle).length` equivalent.
    matches: usize,
}

/* --------------------------------- view -------------------------------- */

pub struct AppView {
    data: DataSource,
    model: ShellModel,
    sidebar_open: bool,
    selected_machine: String,
    selected_workspace: Option<String>,
    /// The machine last declared to the bridge via `machine_select`
    /// (issue #705) — the TS `useMachineSelection` equivalent. Until a
    /// declaration lands, every session — `local` included — runs in
    /// summary detail and `sync_terminals` mounts nothing.
    declared_machine: Option<String>,
    /// Last `BridgeHost::snapshot_seq` seen by `poll_bridge` — the
    /// deferred-focus gate compares it against the seq captured when
    /// `pending_refocus` armed (issue #684).
    snapshot_seq: u64,
    /// `snapshot_seq` at the moment `pending_refocus` armed; the live
    /// gate holds until a newer snapshot lands.
    armed_snapshot_seq: u64,
    /// Whether the armed handoff must wait for a snapshot newer than
    /// `armed_snapshot_seq` (issue #435). `false` resolves against the
    /// current snapshot — for re-selecting a target herdr already
    /// focuses, where the focus RPC produces no state change and no new
    /// snapshot would ever arrive.
    refocus_await_snapshot: bool,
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
    /// Monotonic epoch for `MemoryHost::tick(now_ms)` — the watchdog's
    /// baseline/slope math needs absolute uptime, not per-tick deltas
    /// (issue #688).
    memory_epoch: Instant,
    /// Degraded status driven by consumed `MemoryHostEvent`s (issue
    /// #713): set on `BudgetExceeded`/`SurfaceReloadDue`, cleared on
    /// `Recovered`, rendered as a footer warning — the watchdog's
    /// breach latch is no longer computed-then-discarded.
    memory_degraded: bool,
    /// `SurfaceReloadDue` events recorded as explicitly deferred —
    /// there is no surface-layer reload implementation yet, so each due
    /// event lands here (and in the log) instead of vanishing.
    memory_reload_deferred: u64,
    /// Right-click context menu (issue #748) — cursor-anchored item
    /// list for sidebar machine/workspace rows and tab-strip pills.
    /// Replaced on each trigger; closes on outside press, Esc or item
    /// activation. Rendered above every other overlay.
    context_menu: Option<ContextMenuState>,
    context_menu_focus: FocusHandle,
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
    /// Settings-search state (issue #753) — the TS `query` +
    /// `searchRef` focus analogue: `settings_query` filters the
    /// section nav and the `SETTING_SEARCH` row results;
    /// `settings_search_active` marks the search field as the
    /// keystroke target (click or `/`), mirroring DOM focus on the
    /// SidebarInput.
    settings_query: String,
    settings_search_active: bool,
    /// Modal dialog state (`dialogs.rs`) — confirm-close-workspace,
    /// rename and the issue-#667 suite (machine/pane-details/
    /// pane-message/pane-copy/worktrees/git). Renders above every
    /// other overlay; exactly one at a time.
    dialog: Option<DialogState>,
    dialog_focus: FocusHandle,
    /// Correlated request ids for dialog-suite I/O (`machine_*` frames,
    /// `plugin_call`s and dialog `rpc`s) — `poll_bridge` routes each
    /// `rpc_result` here before the worktree index sees it. One dialog
    /// is open at a time, so a flat map is sufficient.
    dialog_pending: HashMap<String, DialogRequest>,
    /// Monotonic suffix for `dlg-N` request ids.
    dialog_seq: u64,
    /// `pane.link.resolve` requests awaiting `rpc_result` (issue #751)
    /// — request id → `(terminal key, col, row)` so the response lands
    /// on the pane and cell that asked for it (the TS `link.token`
    /// staleness guard).
    link_resolve_pending: HashMap<String, (String, i64, i64)>,
    /// URLs `pane.link.activate` returned — `poll_bridge` has no `cx`,
    /// so the poll callers (`spawn_poll`, `poll_once`) drain this and
    /// open each through `App::open_url` (the TS `window.open`).
    link_open_urls: Vec<String>,
    /// Index of the text field owning keystrokes in the open dialog
    /// (Tab cycles; 0 for single-field dialogs).
    dialog_field: usize,
    /// B7 UI-state persistence (`settings-persistence@1`, issue #667):
    /// `ui-state.json` under the profile config dir. `None` when no
    /// usable location exists — the view stays in-memory, the same
    /// posture as the TS private-mode fallback.
    persist_path: Option<PathBuf>,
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
    /// Plugin-call args editing (issue #716): the panel is non-modal,
    /// so at most one command's args field owns keystrokes —
    /// `plugin_args_active` names its (plugin, command),
    /// `plugin_args_drafts` holds each field's text, and
    /// `plugin_args_focus` is the shared handle only the active row
    /// tracks (an inactive field is a click target, not a focusable
    /// element, so the handle stays unambiguous).
    plugin_args_focus: FocusHandle,
    plugin_args_active: Option<(String, String)>,
    plugin_args_drafts: HashMap<(String, String), String>,
    /// Conversations surface store (`conversations.rs`, issue #716):
    /// per-machine session/status projection behind the
    /// `rebuildup.conversations` plugin dialog — refresh flow,
    /// keep-last-good and capability TTLs live here.
    conversations: ConversationsStore,
    /// Usage surface store (`usage.rs`, issue #716): per-machine
    /// status/quota projection behind the `rebuildup.usage` plugin
    /// dialog — refresh flow, keep-last-good quota and capability
    /// TTLs live here.
    usage: UsageStore,
    /// Handoffs surface store (`handoffs.rs`, issue #716): per-machine
    /// status/list projection behind the `rebuildup.handoff` plugin
    /// dialog — refresh flow, list-error retention and capability
    /// TTLs live here.
    handoffs: HandoffStore,
    /// In-pane find bar (issue #750 — the `PaneTerminal.tsx` search
    /// overlay): one bar at a time, bound to the terminal whose
    /// surface held focus when the chord landed. Non-modal — the
    /// terminal keeps living underneath, like the TS overlay.
    find: Option<FindBar>,
    /// Focus handle for the find query field — the bar's key handler
    /// owns keystrokes while it holds focus (palette/dialog pattern).
    find_focus: FocusHandle,
    /// One-shot guard for the `view.firstFrame` startup mark — live
    /// hosts only (issue #609); fixture mounts never mark.
    first_frame_marked: bool,
    /// Stall-forensics probe (issue #715) — the native port of
    /// `src/lib/diagProbe.ts`. Shared with `BridgeHost` (RPC ledger,
    /// frame counters) and each `PaneLink` (attach ledger); the
    /// heartbeat task and `render` feed it lag/frame-due evidence.
    /// Always on — bounded and allocation-free in steady state; stall
    /// dumps append to `<config>/logs/diag.jsonl`.
    forensics: Arc<Mutex<Forensics>>,
    /// `herdr-t3/perf-gpui` report emitter config (issue #791) —
    /// `Some` only when `HOXAY_PERF_REPORT` is set at mount; the
    /// forensics heartbeat writes the report on its cadence.
    perf_report: Option<crate::perf_report::PerfReportConfig>,
    /// Memoized terminal [`SurfaceColors`] + the palette inputs that
    /// produced it (`sync_terminal_colors`, issue #741): the palette
    /// resolves to one of two token sets, but tests may push arbitrary
    /// palettes, so the key is the resolved terminal-color inputs
    /// compared bit-exact. Unchanged themes skip the ~18-string
    /// rebuild every render.
    terminal_colors_memo: Option<(TerminalColorKey, terminal_surface::SurfaceColors)>,
    /// Successful engine pushes from `sync_terminal_settings` — the
    /// regression counter proving unchanged settings cost zero
    /// `set_font`/`set_scrollback` calls per render (issue #741).
    settings_pushes: u64,
    /// Transient notice toasts (issue #752) — the `notices.ts` port:
    /// semantic store only; `render_notices` presents it stacked at
    /// the Settings → Notifications position.
    notice_store: NoticeStore,
    /// Snapshot-diff attention detector — the `attention.ts` port.
    /// Fed every `rebuild_model` with each machine's latest snapshot;
    /// first snapshot per machine is a baseline and never notifies.
    attention: AttentionTracker,
    /// Hover/detail card (issue #754) — set by `on_hover` on agent
    /// shelf rows and pane bodies, cleared on hover-out/Escape. The
    /// card is non-interactive (no hitbox, no occlusion): it never
    /// steals clicks or blocks the surface beneath it.
    hover_card: Option<HoverCard>,
    /// Resizable sidebar width in px (issue #749) — the TS
    /// `herdr-t3:sidebar-width` store / `useResizeDrag` port. Restored
    /// from `UiState` at mount (floor-clamped like
    /// `readInitialSidebarWidth`), clamped against the live viewport
    /// at render, persisted on rail-drag commit.
    sidebar_width: f32,
    /// In-flight sidebar rail drag — set by the `on_drag` constructor
    /// at drag start, applied by `on_drag_move`, committed and
    /// persisted on the first render after gpui clears `active_drag`
    /// (the `useResizeDrag` `finish(commit)` analogue).
    sidebar_resize: Option<SidebarResizeSession>,
    /// Insertion-indicator hover targets while a reorder drag is
    /// active (issue #749) — written by each pill/row's
    /// capture-phase `on_drag_move` when the pointer is inside its
    /// bounds, cleared when the drag ends.
    tab_drag_hover: Option<DragHover>,
    workspace_drag_hover: Option<DragHover>,
    /// Agents shelf expansion flags (issue #211/#418) — the TS
    /// `agentShelves` store port: persisted per section under
    /// `herdr-t3:sidebar:agents:<section>`, Attention defaults
    /// expanded, the rest collapsed. Absent entries resolve through
    /// `agent_shelf_default_expanded`.
    agent_shelf_expanded: HashMap<AgentSection, bool>,
    /// Session-scoped disclosure limits per shelf (issue #389/#418 —
    /// T3's `settledTail` is not persisted either): each "Show N more"
    /// adds one page on top of the section's current limit.
    agent_shelf_limits: HashMap<AgentSection, usize>,
}

/// Sidebar geometry — the TS `AppShell.tsx` values (issue #749):
/// default 16rem, floor 13rem, and the main content keeps ≥40rem
/// (`MAIN_CONTENT_MIN_WIDTH` in the `maxWidth` clamp).
const SIDEBAR_DEFAULT_WIDTH: f32 = 256.0;
const SIDEBAR_MIN_WIDTH: f32 = 208.0;
const MAIN_CONTENT_MIN_WIDTH: f32 = 640.0;
const TOPBAR_HEIGHT: f32 = 52.0;
const TABSTRIP_HEIGHT: f32 = 36.0;
/// Bridge poll cadence — snapshot pushes are event-driven, this only
/// bounds how fast the UI notices channel deliveries.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// `pane.link.resolve` hover debounce — the 120 ms of
/// `PaneTerminal.tsx` `onLinkPointerMove` (issue #751). Checked on the
/// poll cadence, so the effective latency is debounce + up to one tick.
const LINK_RESOLVE_DEBOUNCE: Duration = Duration::from_millis(120);
/// Forensics heartbeat cadence — the TS `HEARTBEAT_MS` (250 ms).
const FORENSICS_HEARTBEAT: Duration = Duration::from_millis(forensics::HEARTBEAT_MS);

/// Bound on `detached_outboxes` — diagnostic ledgers of unmounted pane
/// terminals kept for tests/`terminal_frames`. Arbitrary-key eviction
/// past the cap; the map is diagnostics-only and never gates sends
/// (issue #688).
const DETACHED_OUTBOX_MAX: usize = 64;

/// Open right-click context menu (issue #748): the item list is built
/// by `context_menu::*` at trigger time and anchored at the cursor.
/// `index` is the arrow-key highlight (item index, separators and
/// disabled rows are skipped by the key handler).
struct ContextMenuState {
    position: Point<Pixels>,
    items: Vec<ContextMenuItem>,
    index: usize,
}

/// Open hover/detail card (issue #754) — the GPUI counterparts of the
/// TS `AgentHoverCard` (Agents-shelf row hover) and the snapshot-
/// honest subset of `PaneContextCard` (pane hover). `pos` is the
/// cursor position captured at hover-start; content re-resolves from
/// the live model every render, so a card whose row/pane disappeared
/// simply stops painting.
#[derive(Debug, Clone)]
enum HoverCard {
    Agent {
        machine: String,
        pane_id: Option<String>,
        pos: Point<Pixels>,
    },
    Pane {
        machine: String,
        pane_id: String,
        pos: Point<Pixels>,
    },
}

/// Anchor for an in-flight sidebar rail drag (issue #749) — the
/// `useResizeDrag` session's `startX`/`width` pair, captured by the
/// `on_drag` constructor once gpui's drag threshold is passed.
#[derive(Debug, Clone, Copy)]
struct SidebarResizeSession {
    start_x: Pixels,
    start_width: f32,
}

/// Which drop target a reorder drag currently hovers (issue #749) —
/// the TS `tabDrop`/`wsDrop` `useState` port. `id` is the tab_id
/// (tab strip) or workspace_id (sidebar row); `side` picks the
/// before/after insertion edge for the indicator and the
/// `insert_index` math.
#[derive(Debug, Clone)]
struct DragHover {
    id: String,
    side: DropSide,
}

/// What an in-flight dialog-suite request id resolves to — the
/// `rpc_result` router in [`AppView::handle_dialog_result`]. Kinds
/// mirror the TS async flows one-to-one; snapshot fields carry the
/// params the result was issued with (selection may have moved on).
#[derive(Debug, Clone)]
enum DialogRequest {
    /// `machine_add`/`machine_update`/`machine_remove` client frame —
    /// the `machine_*` result shares the `rpc_result` channel.
    MachineFrame,
    /// `worktree.list` for the open [`dialogs::WorktreesDialog`].
    WorktreesList,
    /// `worktree.open {workspace_id, path, focus}`.
    WorktreesOpen,
    /// `worktree.create`.
    WorktreesCreate,
    /// `worktree.remove`.
    WorktreesRemove,
    /// Pane-message stage 1: `pane.send_text` — on success the view
    /// issues stage 2 (`pane.send_keys enter`), mirroring the TS
    /// sequential `await`s.
    MessageSendText,
    /// Pane-message stage 2: `pane.send_keys`.
    MessageSendKeys,
    /// `pane.process_info {pane_id}` for the details dialog.
    DetailsProcess,
    /// `agent.explain {target}` (agent panes only).
    DetailsExplain,
    /// `agent.read {target, lines:30, format:"text", strip_ansi}`.
    DetailsRead,
    /// One `conversations history` page of the copy dialog's bounded
    /// transcript read (`TRANSCRIPT_MAX_PAGES` total).
    CopyTranscriptPage,
    /// `agent.read` 400-line fallback — only when no live terminal
    /// surface is mounted for the pane.
    CopyAgentRead,
    /// Git plugin `capability` probe.
    GitCapability,
    /// Git plugin `status`.
    GitStatus,
    /// Git plugin `files`.
    GitFiles,
    /// Git plugin `diff` — `staged`/`path` are the params issued.
    GitDiff { staged: bool, path: Option<String> },
    /// Git plugin `log` — `skip` is the load-more offset (0 = first
    /// page, which replaces the commit list).
    GitLog { skip: usize },
    /// Git plugin `compare` — args baked at issue time.
    GitCompare,
    /// Git plugin `remote` — the sync section's remote list.
    GitRemote,
    /// Git plugin `pr status`.
    GitPrStatus,
    /// Git plugin `pr list` — args (state/head/repo) baked at issue.
    GitPrList,
    /// Git plugin `pr view` — `number` is the requested PR.
    GitPrView { number: f64 },
    /// Git mutation (`stage`/`unstage`/`commit`) — on success the
    /// status+files pair refetches (the TS `onChanged`).
    GitMutation { command: String },
    /// Sync/forge mutation (`branch`/`upstream`/`fetch`/`push`/`pr
    /// create`) — `slot` picks the feedback struct and the post-
    /// mutation refetch set.
    GitSyncMutation { slot: GitSyncSlot, command: String },
    /// Conversations refresh step 1: `plugin_list` discovery for the
    /// open surface's machine.
    ConversationsList { machine: String },
    /// Conversations refresh step 2: the `capability` meta-command.
    ConversationsCapability { machine: String },
    /// Conversations refresh step 3: `sessions` — `contract`/`version`
    /// are the capability verdict the ready status reports.
    ConversationsSessions {
        machine: String,
        contract: String,
        version: String,
    },
    /// `history` page for one expanded session — page one replaces,
    /// a `--cursor` page appends like the TS `loadMore`.
    ConversationsHistory {
        session_key: String,
        append: bool,
    },
    /// `search` page — same replace/append cursor rule.
    ConversationsSearch { query: String, append: bool },
    /// `show` resolution for one expanded event row; `key` is the
    /// `conversations::show_key` the detail renders under.
    ConversationsShow { key: String },
    /// `index` mutation (120 s timeout) — on success the session list
    /// refreshes like the TS `indexNow` `.then`.
    ConversationsIndex { machine: String },
    /// Usage refresh step 1: `plugin_list` discovery for the open
    /// surface's machine.
    UsageList { machine: String },
    /// Usage refresh step 2: the `capability` meta-command.
    UsageCapability { machine: String },
    /// Usage refresh step 3: `quota` — `contract`/`version` are the
    /// capability verdict the ready status reports.
    UsageQuota {
        machine: String,
        contract: String,
        version: String,
    },
    /// `usage` aggregation — `key` is the dialog's issued options
    /// signature; stale responses (filters changed since) drop.
    UsageReport { machine: String, key: String },
    /// `cost` aggregation — same options signature rule.
    UsageCost { machine: String, key: String },
    /// `divergence` aggregation — same options signature rule.
    UsageDivergence { machine: String, key: String },
    /// Handoffs refresh step 1: `plugin_list` discovery for the open
    /// surface's machine.
    HandoffsList { machine: String },
    /// Handoffs refresh step 2: the `capability` meta-command
    /// (`capabilityOk` gates the `list` call).
    HandoffsCapability { machine: String },
    /// Handoffs refresh step 3: `list --limit 500` — `contract`/
    /// `version` are the capability verdict the ready status reports.
    HandoffsRegistry {
        machine: String,
        contract: String,
        version: String,
    },
    /// Lazy `list --status <filter> --limit 500` — `key` is the
    /// dialog's issued filter signature; stale responses drop.
    HandoffsFilteredList { machine: String, key: String },
    /// `status <id> --no-reconcile` for the open record detail —
    /// `key` is the `machine\nid\nnonce` fetch signature.
    HandoffsStatus { machine: String, key: String },
    /// `resume-info` for the collapsible provider table.
    HandoffsResumeInfo { machine: String },
    /// Surface `handoffCapability` probe — feeds the mutation gating
    /// and contract line (separate from the refresh capability call,
    /// like the TS store/surface split).
    HandoffsProbe { machine: String },
    /// `execute`/`delegate`/`merge-back` mutation (120 s timeout) —
    /// `key` is the `machine\nrecord_id\nnonce` signature so a stale
    /// response cannot apply to a different selection.
    HandoffsMutation {
        machine: String,
        command: String,
        key: String,
    },
}

/// Recovery action offered by a canvas session-state notice (issue
/// #421) — mirrors the `EmptyContent` buttons of the TS
/// `WorkspaceCanvas` session branches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanvasAction {
    /// `ensureMachine(machine)` — stale/down Retry+Reconnect.
    Reconnect,
    /// `ensureMachine(machine)` labelled Retry — the error branch.
    Retry,
    /// `navigate(settingsHash("connections"))` — the disabled branch.
    OpenConnections,
}

/// Which `GitSyncSection`/`GitPrSection` feedback a
/// [`DialogRequest::GitSyncMutation`] resolves into — the TS keeps a
/// separate `useGitMutation` per control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GitSyncSlot {
    BranchCreate,
    BranchSwitch,
    Upstream,
    Fetch,
    Push,
    PrCreate,
}

impl AppView {
    /// Live product entry: connect the local herdr session and poll it
    /// on the UI executor. Called inside `cx.new` (see `lib::run` /
    /// `TestAppContext::add_window_view`).
    pub fn live(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::bare(DataSource::Live(BridgeHost::start()), cx);
        view.spawn_poll(cx);
        // Issue #609: view + bridge wiring done — everything after this
        // point is first-frame/operable work.
        startup::mark("view.construct");
        view
    }

    /// Mount over caller-supplied data — headless tests and fixtures.
    /// `window`/`cx` are accepted for signature parity with `live`.
    pub fn with_model(_window: &mut Window, cx: &mut Context<Self>, data: FixtureData) -> Self {
        Self::bare(DataSource::Fixture(data), cx)
    }

    fn bare(data: DataSource, cx: &mut Context<Self>) -> Self {
        // Profile dir resolution shared by `persist_path` (ui-state)
        // and the forensics dump log — Live resolves the platform
        // config dir, fixtures persist solely through an explicit
        // `persist_dir` opt-in so tests stay hermetic (issue #715).
        let state_dir = match &data {
            DataSource::Live(_) => persist::config_dir(),
            DataSource::Fixture(f) => f.persist_dir.clone(),
        };
        let forensics = Arc::new(Mutex::new(Forensics::new(state_dir.as_ref().map(
            |d| d.join("logs").join(forensics::DIAG_LOG_FILE),
        ))));
        let mut view = Self {
            data,
            model: ShellModel::default(),
            sidebar_open: true,
            selected_machine: "local".to_string(),
            selected_workspace: None,
            declared_machine: None,
            snapshot_seq: 0,
            armed_snapshot_seq: 0,
            refocus_await_snapshot: true,
            sidebar_scroll: ScrollHandle::new(),
            _appearance_sub: None,
            terminals: HashMap::new(),
            detached_outboxes: HashMap::new(),
            memory_host: MemoryHost::for_platform(),
            last_memory_tick: Instant::now(),
            memory_epoch: Instant::now(),
            memory_degraded: false,
            memory_reload_deferred: 0,
            context_menu: None,
            context_menu_focus: cx.focus_handle(),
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
            settings_query: String::new(),
            settings_search_active: false,
            dialog: None,
            dialog_focus: cx.focus_handle(),
            dialog_pending: HashMap::new(),
            dialog_seq: 0,
            link_resolve_pending: HashMap::new(),
            link_open_urls: Vec::new(),
            dialog_field: 0,
            pending_refocus: false,
            worktrees: WorktreeIndex::new(),
            plugins: PluginPanel::new(),
            plugin_panel_open: false,
            plugin_args_focus: cx.focus_handle(),
            plugin_args_active: None,
            plugin_args_drafts: HashMap::new(),
            conversations: ConversationsStore::new(),
            usage: UsageStore::new(),
            handoffs: HandoffStore::new(),
            find: None,
            find_focus: cx.focus_handle(),
            first_frame_marked: false,
            root_focused: false,
            persist_path: None,
            forensics: forensics.clone(),
            perf_report: crate::perf_report::PerfReportConfig::from_env(),
            terminal_colors_memo: None,
            settings_pushes: 0,
            notice_store: NoticeStore::default(),
            attention: AttentionTracker::default(),
            hover_card: None,
            sidebar_width: SIDEBAR_DEFAULT_WIDTH,
            sidebar_resize: None,
            tab_drag_hover: None,
            workspace_drag_hover: None,
            agent_shelf_expanded: state_projections::AGENT_SECTIONS
                .iter()
                .map(|s| (*s, agent_shelf_default_expanded(*s)))
                .collect(),
            agent_shelf_limits: HashMap::new(),
        };
        // B7: restore persisted appearance + settings before the first
        // model build so the initial palette/keys honor the saved mode.
        // Only the live product path resolves the platform config dir;
        // fixtures persist solely through an explicit `persist_dir`
        // opt-in so tests stay hermetic.
        view.persist_path = state_dir.as_ref().map(|d| persist::state_path(d));
        // Forensics: the live bridge records correlated sends/results
        // and inbound frame types against the shared probe (issue
        // #715). Fixture mounts keep the probe for view-side evidence
        // (heartbeat, frame-due, attach ledger) without a transport.
        if let DataSource::Live(bridge) = &mut view.data {
            bridge.set_forensics(forensics);
        }
        if let Some(state) = view
            .persist_path
            .as_deref()
            .map(persist::load)
        {
            view.appearance = state.appearance;
            view.settings = state.settings;
            // Issue #687: the sidebar and the docked Plugins panel
            // restore their open flags like the TS `sidebar-open` /
            // right-panel stores do.
            view.sidebar_open = state.sidebar_open;
            view.plugin_panel_open = state.plugins_panel_open;
            // Issue #749: the TS `readInitialSidebarWidth` floor —
            // the viewport-relative ceiling is enforced at render.
            if let Some(width) = state.sidebar_width {
                view.sidebar_width = width.max(SIDEBAR_MIN_WIDTH);
            }
            // Issue #418: per-section Agents shelf expansion restores
            // like the TS `herdr-t3:sidebar:agents:<section>` keys;
            // absent sections keep the mount defaults.
            for (name, expanded) in &state.agent_shelves {
                if let Some(section) = state_projections::AGENT_SECTIONS
                    .iter()
                    .find(|s| s.as_str() == name)
                {
                    view.agent_shelf_expanded.insert(*section, *expanded);
                }
            }
        }
        view.rebuild_model();
        view.spawn_forensics(cx);
        crate::perf_driver::spawn(cx);
        view
    }

    /// Forensics heartbeat (issue #715): every 250 ms the task wakes
    /// the UI thread and feeds the probe — the gap between ticks is
    /// the event-loop-lag measurement (a blocked main thread delays
    /// the next tick, exactly like the TS `setInterval` heartbeat). It
    /// also samples the AttachEgress queue depth. Runs for fixture
    /// mounts too; under `TestAppContext` the background timer simply
    /// never fires, which is harmless.
    fn spawn_forensics(&mut self, cx: &mut Context<Self>) {
        // Resource sampling + report cadence (issue #791): every 4th
        // heartbeat (1 Hz) takes an RSS/heap/CPU sample; every
        // `interval` of ticks the perf-gpui report rewrites atomically.
        let report_ticks = self
            .perf_report
            .as_ref()
            .map(|c| (c.interval.as_millis() / FORENSICS_HEARTBEAT.as_millis()).max(1) as u32);
        cx.spawn(
            async move |this: gpui::WeakEntity<Self>, cx: &mut gpui::AsyncApp| {
                let mut tick: u32 = 0;
                loop {
                    cx.background_executor().timer(FORENSICS_HEARTBEAT).await;
                    tick = tick.wrapping_add(1);
                    let alive = this
                        .update(cx, |view, _cx| {
                            view.forensics.lock().unwrap().heartbeat();
                            let depth: usize = view
                                .terminals
                                .values()
                                .map(|t| t.io.borrow().egress.pending_count())
                                .sum();
                            view.forensics.lock().unwrap().note_egress_depth(depth);
                            if tick % 4 == 1 {
                                view.note_perf_sample();
                            }
                            // Clone the config out before the &mut
                            // call — `cfg` borrows `view`.
                            let report_due = match (&view.perf_report, report_ticks) {
                                (Some(cfg), Some(every)) if tick % every == 1 => {
                                    Some(cfg.clone())
                                }
                                _ => None,
                            };
                            if let Some(cfg) = report_due {
                                view.write_perf_report(&cfg);
                            }
                        })
                        .is_ok();
                    if !alive {
                        break;
                    }
                }
            },
        )
        .detach();
    }

    /// One perf-gpui resource sample (issue #791): RSS via
    /// `os_mem::process_rss_bytes`, heap = MemoryHost aggregate
    /// session-probe bytes, cpu = cumulative process CPU-ms. All
    /// probes are best-effort — `None` fields stay unmeasured.
    fn note_perf_sample(&mut self) {
        let rss_mb = terminal_render::os_mem::process_rss_bytes()
            .map(|b| b / (1024 * 1024));
        let heap_mb = self
            .memory_host
            .as_ref()
            .map(|h| h.diagnostics().budget.total_bytes / (1024 * 1024));
        let cpu_ms = terminal_render::os_mem::process_cpu_time_ms();
        self.forensics
            .lock()
            .unwrap()
            .note_resource_sample(rss_mb, heap_mb, cpu_ms);
    }

    /// Assemble + atomically write the `herdr-t3/perf-gpui` report
    /// (issue #791). Runs on the heartbeat cadence while
    /// `HOXAY_PERF_REPORT` is set; failures are dropped silently —
    /// measurement must never break the product path.
    fn write_perf_report(&mut self, cfg: &crate::perf_report::PerfReportConfig) {
        let snapshot = self.forensics.lock().unwrap().perf_snapshot();
        let memory_host = self
            .memory_host
            .as_ref()
            .and_then(|h| h.diagnostics_json().ok());
        let marks = crate::startup::marks();
        let cpu_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let now_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let scenario = crate::perf_driver::scenario_label();
        let report = crate::perf_report::build_report(
            &crate::perf_report::ReportInputs {
                snapshot: &snapshot,
                memory_host: memory_host.as_ref(),
                marks: &marks,
                now_unix_ms,
                cpu_count,
                scenario: &scenario,
            },
        );
        let _ = crate::perf_report::write_report(&cfg.path, &report);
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
                        // `pane.link.activate` results → OS browser
                        // (issue #751) — `poll_bridge` has no `cx`, so
                        // URLs drain here.
                        for url in view.take_link_urls() {
                            cx.open_url(&url);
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

    /// Current sidebar width in px (issue #749) — test/debug
    /// accessor for the rail drag.
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_width
    }

    /// Current shell model — read-only accessor for tests/diagnostics.
    pub fn shell_model(&self) -> &ShellModel {
        &self.model
    }

    /// Test/diagnostic accessor: mounted terminal keys plus each
    /// surface's `FocusHandle` debug form — used by the live pane-ops
    /// leg to identify focus that landed on a stale handle (issue #684).
    #[doc(hidden)]
    pub fn debug_terminal_focus_handles(&self, cx: &App) -> Vec<(String, String)> {
        let mut out: Vec<_> = self
            .terminals
            .iter()
            .map(|(k, t)| (k.clone(), format!("{:?}", t.view.read(cx).focus_handle())))
            .collect();
        out.sort();
        out
    }

    /// Test/diagnostic accessor: `(machine, zoomed)` per layout in the
    /// bridge's latest parsed snapshot (live legs only).
    #[doc(hidden)]
    pub fn debug_snapshot_zoomed(&self) -> Vec<(String, Vec<(String, bool)>)> {
        let DataSource::Live(b) = &self.data else {
            return Vec::new();
        };
        b.snapshots
            .iter()
            .map(|(m, s)| {
                (
                    m.clone(),
                    s.layouts
                        .iter()
                        .flatten()
                        .map(|l| (l.tab_id.clone().unwrap_or_default(), l.zoomed == Some(true)))
                        .collect(),
                )
            })
            .collect()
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

    /// Whether the in-pane find bar is open (issue #750).
    pub fn find_open(&self) -> bool {
        self.find.is_some()
    }

    /// Find-bar state for tests/diagnostics: `(pane_key, query,
    /// match_count)` while open, `None` when closed.
    pub fn find_state(&self) -> Option<(String, String, usize)> {
        self.find
            .as_ref()
            .map(|f| (f.pane.clone(), f.query.clone(), f.matches))
    }

    /// Test hook: which overlay focus handle currently holds window
    /// focus (`contextmenu`/`settings`/`palette`/`goto`/`dialog`/`find`/`root`/`other`).
    pub fn focused_overlay(&self, window: &Window) -> &'static str {
        if self.context_menu_focus.is_focused(window) {
            "contextmenu"
        } else if self.settings_focus.is_focused(window) {
            "settings"
        } else if self.palette_focus.is_focused(window) {
            "palette"
        } else if self.goto_focus.is_focused(window) {
            "goto"
        } else if self.dialog_focus.is_focused(window) {
            "dialog"
        } else if self.find_focus.is_focused(window) {
            "find"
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

    /* -------- parity observation/act surface (issue #705) ------------ */

    /// Drive one bridge poll outside the render loop — the JSON-lines
    /// parity host (`herdr-parity-host`) has no window paint cadence,
    /// so each command first drains the bridge exactly like the
    /// `spawn_poll` loop would, then repaints via `cx.notify`.
    pub fn poll_once(&mut self, cx: &mut Context<Self>) {
        if self.poll_bridge() {
            cx.notify();
        }
        for url in self.take_link_urls() {
            cx.open_url(&url);
        }
    }

    /// Drain pane-link URLs awaiting `App::open_url` — the poll sites
    /// own the `Context`; `poll_bridge` only collects them (issue
    /// #751, the TS `window.open(url, "_blank", "noopener,noreferrer")`).
    pub fn take_link_urls(&mut self) -> Vec<String> {
        std::mem::take(&mut self.link_open_urls)
    }

    /// The sidebar workspace rows as JSON — the parity corpus
    /// `state.workspaces` contract (`{machine, workspace_id, title,
    /// selected}`). Read from the shell model, i.e. exactly what the
    /// sidebar renders.
    pub fn parity_workspaces(&self) -> serde_json::Value {
        let rows: Vec<serde_json::Value> = self
            .model
            .sidebar
            .iter()
            .flat_map(|g| {
                g.workspaces.iter().map(move |w| {
                    serde_json::json!({
                        "machine": g.machine.id,
                        "workspace_id": w.workspace_id,
                        "title": w.title,
                        "selected": w.selected,
                    })
                })
            })
            .collect();
        serde_json::Value::Array(rows)
    }

    /// Agents the delivered snapshots report for the shown machine —
    /// the parity corpus `state.agents` contract (`{id, label, state}`).
    /// Honest by construction: only what the snapshot carries, mapped
    /// to what the shell can show (the agent status badges on
    /// workspace/tab rows).
    pub fn parity_agents(&self) -> serde_json::Value {
        let snapshot = match &self.data {
            DataSource::Live(b) => self
                .model
                .content_machine
                .as_deref()
                .or(Some(self.selected_machine.as_str()))
                .and_then(|m| b.snapshots.get(m)),
            DataSource::Fixture(f) => self
                .model
                .content_machine
                .as_deref()
                .or(Some(self.selected_machine.as_str()))
                .and_then(|m| f.snapshots.get(m)),
        };
        let rows: Vec<serde_json::Value> = snapshot
            .and_then(|s| s.agents.as_ref())
            .map(|agents| {
                agents
                    .iter()
                    .map(|a| {
                        serde_json::json!({
                            "id": a.pane_id.clone().or_else(|| a.name.clone()).unwrap_or_default(),
                            "label": a.name.clone().unwrap_or_else(|| "agent".to_string()),
                            "state": a.agent_status.clone().unwrap_or_else(|| "unknown".to_string()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        serde_json::Value::Array(rows)
    }

    /// Select a workspace the way the sidebar row does — same
    /// `select_workspace` path a click takes. `machine` may be omitted
    /// when the workspace lives on the selected machine.
    pub fn parity_select_workspace(
        &mut self,
        machine: Option<String>,
        workspace_id: &str,
        cx: &mut Context<Self>,
    ) {
        let machine = machine
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| self.selected_machine.clone());
        self.select_workspace(machine, workspace_id.to_string(), cx);
    }

    /* ---------------- perf driver accessors (issue #796) ---------------- */

    /// Whether the data source is a live bridge — the workload driver
    /// only runs there (fixture mounts have no herdr to drive).
    pub(crate) fn driver_is_live(&self) -> bool {
        matches!(self.data, DataSource::Live(_))
    }

    /// Forensics probe handle — the driver records leg windows, switch
    /// marks and reads the uptime clock through it.
    pub(crate) fn driver_forensics(&self) -> &Arc<Mutex<Forensics>> {
        &self.forensics
    }

    /// `(machine, workspace_id)` pairs across every snapshotted
    /// machine, in sidebar order — the driver's workspace pool.
    pub(crate) fn driver_workspaces(&self) -> Vec<(String, String)> {
        self.model
            .sidebar
            .iter()
            .flat_map(|g| {
                g.workspaces
                    .iter()
                    .map(|w| (w.machine.clone(), w.workspace_id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// `(pane_id, has_terminal)` for every pane herdr reports in
    /// `workspace_id` on `machine` — read from the held snapshot, so
    /// hidden workspaces' panes are reachable too (the driver targets
    /// panes by `pane_id` RPCs; canvas visibility is not required).
    pub(crate) fn driver_panes(&self, machine: &str, workspace_id: &str) -> Vec<(String, bool)> {
        let DataSource::Live(b) = &self.data else {
            return Vec::new();
        };
        b.snapshots
            .get(machine)
            .and_then(|s| s.panes.as_ref())
            .map(|panes| {
                panes
                    .iter()
                    .filter(|p| p.workspace_id.as_deref() == Some(workspace_id))
                    .filter_map(|p| {
                        p.pane_id
                            .clone()
                            .map(|id| (id, p.terminal_id.is_some()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// RPC through the same `bridge_rpc_mut` path the shell chrome
    /// uses — fixture mounts record it like any other RPC.
    pub(crate) fn driver_rpc(&mut self, machine: &str, method: &str, params: serde_json::Value) {
        self.bridge_rpc_mut(machine, method, params);
    }

    /// Workspace selection through the real `select_workspace` path —
    /// navigation forensics, `workspace.focus` RPC and model rebuild
    /// all behave exactly like a sidebar click.
    pub(crate) fn driver_select_workspace(
        &mut self,
        machine: &str,
        workspace_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.select_workspace(machine.to_string(), workspace_id.to_string(), cx);
    }

    /// Focus a pane for keyboard delivery, mirroring a user click on
    /// the canvas pane: server-side `focus_pane` plus window focus on
    /// the mounted terminal surface. Returns `false` when no terminal
    /// is mounted for the pane (wrong workspace, closed, or no
    /// `terminal_id`) — the caller reports "no such affordance" rather
    /// than faking a focus.
    pub fn parity_focus_pane(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.focus_pane(pane_id.to_string(), cx);
        let suffix = format!(":{pane_id}");
        let key = self
            .terminals
            .keys()
            .find(|k| k.as_str() == pane_id || k.ends_with(&suffix))
            .cloned();
        let Some(key) = key else {
            return false;
        };
        let Some(t) = self.terminals.get(&key) else {
            return false;
        };
        let fh = t.view.read(cx).focus_handle();
        window.focus(&fh);
        true
    }

    /// The text the user can see right now: sidebar workspace rows,
    /// content chrome (title/tabs/pane titles) and every mounted
    /// terminal's rendered viewport — the parity corpus
    /// `state.visible_text` contract.
    pub fn parity_visible_text(&self, cx: &App) -> String {
        let mut out = String::new();
        for g in &self.model.sidebar {
            for w in &g.workspaces {
                out.push_str(&w.title);
                out.push('\n');
            }
        }
        if let Some(content) = &self.model.content {
            out.push_str(&content.title);
            out.push('\n');
            for tab in &content.tabs {
                out.push_str(&tab.title);
                out.push('\n');
            }
            for pane in &content.canvas {
                out.push_str(&pane.title);
                out.push('\n');
            }
        }
        // Agents shelves — the TS `WorkspaceSidebar` Agents region
        // (issue #729): every agent across live machines, grouped by
        // section, rendered inside the sidebar scroll like the <md
        // inline shelves.
        for shelf in &self.model.agents {
            out.push_str(shelf.label);
            out.push('\n');
            for row in &shelf.rows {
                out.push_str(&row.name);
                out.push('\n');
                out.push_str(&row.state_label);
                out.push('\n');
                if let Some(target) = &row.work_target {
                    out.push_str(target);
                    out.push('\n');
                }
                if let Some(agent_name) = &row.agent_name {
                    out.push_str(agent_name);
                    out.push('\n');
                }
            }
        }
        for t in self.terminals.values() {
            out.push_str(&t.view.read(cx).visible_text());
            out.push('\n');
        }
        out
    }

    /// Pane ids with a mounted terminal on the shown canvas — the
    /// parity host's `enumerate "pane"` answer. Ids come from the
    /// content model (never guessed from the terminal key, whose
    /// `machine:pane_id` split is ambiguous when pane ids contain ':').
    pub fn parity_pane_ids(&self) -> Vec<String> {
        let Some(content) = &self.model.content else {
            return Vec::new();
        };
        content
            .canvas
            .iter()
            .filter(|p| {
                self.terminals
                    .contains_key(&terminal_key(&content.machine, &p.pane_id))
            })
            .map(|p| p.pane_id.clone())
            .collect()
    }

    /// Diagnostic JSON for the parity host's `state.debug` observe —
    /// mounted-terminal count plus per-canvas-pane eligibility, so a
    /// "no mounted terminal" failure shows *why* (issue #705).
    pub fn parity_debug(&self) -> serde_json::Value {
        let (summary, machine_errors) = match &self.data {
            DataSource::Live(b) => {
                let m = self
                    .model
                    .content_machine
                    .as_deref()
                    .or(Some(self.selected_machine.as_str()))
                    .unwrap_or("");
                (b.is_summary(m), b.machine_errors.clone())
            }
            DataSource::Fixture(_) => (false, Default::default()),
        };
        let canvas = self
            .model
            .content
            .as_ref()
            .map(|c| {
                c.canvas
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "pane_id": p.pane_id,
                            "terminal_state": format!("{:?}", p.terminal_state),
                            "terminal_id": p.terminal_id,
                            "closed": p.closed,
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        serde_json::json!({
            "terminals": self.terminals.len(),
            "summary": summary,
            "machine_errors": machine_errors,
            "canvas": canvas,
        })
    }

    /// One mounted terminal's rendered text by pane id — the parity
    /// host's `terminal.text` observe. `None` when no surface is
    /// mounted for the pane.
    pub fn parity_terminal_text(&self, pane_id: &str, cx: &App) -> Option<String> {
        let suffix = format!(":{pane_id}");
        let key = self
            .terminals
            .keys()
            .find(|k| k.as_str() == pane_id || k.ends_with(&suffix))
            .cloned()?;
        let t = self.terminals.get(&key)?;
        Some(t.view.read(cx).visible_text())
    }

    /// Active settings section.
    pub fn settings_section(&self) -> SettingsSection {
        self.settings_section
    }

    /// Current settings store — read-only (tests/diagnostics).
    pub fn settings(&self) -> &AppSettings {
        &self.settings
    }

    /// Live settings-search query (issue #753) — read-only.
    pub fn settings_query(&self) -> &str {
        &self.settings_query
    }

    /// Sections the settings nav currently shows for the live query —
    /// the `visibleSections` filter result (issue #753; test/diagnostic
    /// read since `debug_bounds` accumulates across frames and cannot
    /// prove a filtered-out row is gone).
    pub fn settings_nav_sections(&self) -> Vec<SettingsSection> {
        settings_sections_matching(&self.settings_query)
    }

    /// Anchors of the `SETTING_SEARCH` rows the nav currently lists —
    /// the `settingResults` filter result (issue #753).
    pub fn settings_search_anchors(&self) -> Vec<&'static str> {
        setting_search_results(&self.settings_query)
            .iter()
            .map(|e| e.anchor)
            .collect()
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

    /// Disclosure state for one Agents shelf (issue #418) —
    /// `(expanded, limit, hidden, visible row keys)` in render order.
    /// `limit` is `None` for the uncapped Attention shelf. Read-only
    /// test/diagnostic hook: `debug_bounds` accumulates stale entries
    /// across frames, so "Show N more" disappearance and hidden-row
    /// absence are asserted through this resolved state instead.
    pub fn agent_shelf_state(
        &self,
        section: AgentSection,
    ) -> Option<(bool, Option<usize>, usize, Vec<String>)> {
        let shelf = self.model.agents.iter().find(|s| s.section == section)?;
        let expanded = self.agent_shelf_expanded(section);
        let limit = if agent_shelf_uncapped(section) {
            None
        } else {
            Some(self.agent_shelf_limit(section))
        };
        let (visible, hidden) = shelf_rows(&shelf.rows, expanded, limit);
        let row_keys = visible
            .iter()
            .map(|row| {
                row.pane_id
                    .clone()
                    .unwrap_or_else(|| row.name.clone())
            })
            .collect();
        Some((expanded, limit, hidden, row_keys))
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
        let mut link_regions_changed = false;
        for result in rpc_results {
            // Dialog-suite correlation first — a consumed id never
            // reaches the worktree index (its own `pending` map would
            // ignore it anyway, but routing here keeps one owner per
            // request).
            if let Some(request) = self.dialog_pending.remove(&result.id) {
                self.handle_dialog_result(request, result);
                continue;
            }
            // Pane-link correlation (issue #751): `lnk-res-` results
            // install regions on the pane surface, `lnk-act-` results
            // queue the URL for the poll caller's `open_url`. Failures
            // are the designed inert fallback — `lnk-` ids never reach
            // `machine_errors`.
            if result.id.starts_with(LINK_RESOLVE_PREFIX)
                || result.id.starts_with(LINK_ACTIVATE_PREFIX)
            {
                link_regions_changed |= self.handle_link_rpc_result(&result);
                continue;
            }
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
        // Declare the detail machine once per selection — TS
        // `useMachineSelection` parity (issue #705). Without it the hub
        // leaves every session, `local` included, in summary detail and
        // no terminal ever mounts. User-driven `machine_select` paths
        // (`select_machine`, cross-machine `select_workspace`) update
        // `declared_machine` too, so this only fires for selections the
        // view made without an explicit frame.
        if let DataSource::Live(bridge) = &self.data {
            self.snapshot_seq = bridge.snapshot_seq();
            if self.declared_machine.as_deref() != Some(self.selected_machine.as_str()) {
                let machine = self.selected_machine.clone();
                let _ = bridge.send_client_frame(serde_json::json!({
                    "type": "machine_select",
                    "machine": machine,
                }));
                self.declared_machine = Some(machine);
            }
        }
        // Terminal-direction frames (attach data, mouse capture, scroll
        // reports) are model-irrelevant but still need a view pass so
        // the mounted surfaces repaint — `BridgeHost` reports them as
        // non-changes, so the repaint signal is the non-empty inbound
        // drain itself (issue #688).
        let repaint = !inbound.is_empty();
        if repaint {
            self.apply_terminal_inbound(inbound);
        }
        // Engine query replies + egress promotion/flush run on the poll
        // cadence so they are not gated on unrelated frame traffic.
        let io_changed = self.sync_terminal_io();
        // Pane-link hover probes → debounced `pane.link.resolve` and
        // region clears (issue #751).
        let links_changed = self.sync_terminal_links();
        // MemoryHost watchdog — 30 s cadence (its own interval constant).
        // `now_ms` is monotonic uptime from `memory_epoch`, NOT the
        // delta since the last tick: the watchdog's slope/baseline math
        // needs an absolute clock (issue #688 — the previous code reset
        // `last_memory_tick` first and fed `elapsed()` of the fresh
        // instant, so every sample landed at ~0 ms and the 2 h history
        // window could never age out).
        if self.last_memory_tick.elapsed() >= Duration::from_secs(30) {
            self.last_memory_tick = Instant::now();
            let now_ms = self
                .memory_epoch
                .elapsed()
                .as_millis()
                .min(u64::MAX as u128) as u64;
            if let Some(host) = &mut self.memory_host {
                // Consume the tick's events (issue #713): level changes,
                // breach latch, reload-due and recovery all land in
                // `on_memory_host_event` — previously the `MemoryTick`
                // was computed and discarded.
                let events = host.tick(now_ms).events;
                for event in events {
                    self.on_memory_host_event(event);
                }
            }
        }
        // Notice auto-dismiss (issue #752): the 10 s visible budget
        // drains on the poll cadence; expiry repaints so toasts leave
        // on time. Live-only like the rest of this pass — fixture
        // mounts drive expiry through `expire_notices` in tests.
        let notices_changed = self.notice_store.expire(Instant::now()) > 0;
        // Forensics frame-due (issue #715): any bridge/poll-driven
        // change requests a repaint — `note_render` measures how long
        // the due sat before the frame turned (`frame_stall` evidence).
        let repaint_needed = changed
            || repaint
            || io_changed
            || plugin_changed
            || notices_changed
            || links_changed
            || link_regions_changed;
        if repaint_needed {
            self.forensics.lock().unwrap().note_frame_due();
        }
        repaint_needed
    }

    /// Act on one [`MemoryHostEvent`] from the watchdog tick (issue
    /// #713). `BudgetExceeded` latches the degraded footer status;
    /// `SurfaceReloadDue` is recorded as an explicit deferred marker —
    /// the TS `win.reload()` equivalent has no surface-layer reload
    /// implementation on this host yet, so the due event is logged and
    /// counted rather than silently dropped (a real reload must recreate
    /// the surface layer only — sessions, drafts and attach state
    /// survive, per the `MemoryHostEvent` contract).
    pub fn on_memory_host_event(&mut self, event: MemoryHostEvent) {
        match event {
            MemoryHostEvent::LevelChanged { from, to } => {
                eprintln!("herdr-ui: memory watchdog level {from:?} -> {to:?}");
            }
            MemoryHostEvent::BudgetExceeded {
                total_mb,
                hard_cap_mb,
            } => {
                eprintln!(
                    "herdr-ui: memory budget exceeded ({total_mb} MiB >= {hard_cap_mb} MiB cap) — degraded"
                );
                self.memory_degraded = true;
            }
            MemoryHostEvent::SurfaceReloadDue {
                total_mb,
                hard_cap_mb,
            } => {
                eprintln!(
                    "herdr-ui: memory breach persists ({total_mb} MiB >= {hard_cap_mb} MiB cap) — \
                     surface reload due, deferred (no surface-layer reload implemented)"
                );
                self.memory_degraded = true;
                self.memory_reload_deferred += 1;
            }
            MemoryHostEvent::Recovered => {
                eprintln!("herdr-ui: memory pressure recovered");
                self.memory_degraded = false;
            }
        }
    }

    /// Whether the memory watchdog currently reports a breach/degraded
    /// state — the footer warning's source (issue #713).
    pub fn memory_degraded(&self) -> bool {
        self.memory_degraded
    }

    /// `SurfaceReloadDue` events recorded as deferred (issue #713).
    pub fn memory_reload_deferred(&self) -> u64 {
        self.memory_reload_deferred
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
                    // Forensics: first attach-stream bytes resolve the
                    // pane's pending `subscribe_terminal` (issue #715).
                    self.forensics
                        .lock()
                        .unwrap()
                        .note_terminal_data(&machine, &pane_id);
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
                        // TS parity (`PaneTerminal.tsx`): `viewport_rows`
                        // falls back to the surface's measured grid rows —
                        // `scroll.viewport_rows ?? gridRef.current.rows` —
                        // and only a resolved 0 skips `host_scroll_changed`
                        // (a guessed 0 would drop selection). `PaneIo.grid`
                        // is the same measurement the TS `gridRef` tracks.
                        let mut viewport_rows = viewport_rows;
                        if viewport_rows == 0 {
                            viewport_rows = t
                                .io
                                .borrow()
                                .grid
                                .map(|(_, rows)| rows)
                                .unwrap_or(0);
                        }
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
                TerminalInbound::Closed {
                    machine,
                    pane_id,
                    ..
                } => {
                    // Forensics: a close resolves a pending subscribe
                    // as dropped (issue #715).
                    self.forensics
                        .lock()
                        .unwrap()
                        .note_terminal_closed(&machine, &pane_id);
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
        // BEL → bell-dot drain + 900 ms expiry (issue #752) — folded
        // into the same per-tick bool so a lit/cleared dot repaints.
        drained |= self.sync_terminal_bells();
        drained
    }

    /// Drain per-pane BEL counters into `PaneIo::bell_at` and expire
    /// stale dots — the `onBell` 900 ms indicator of
    /// `PaneTerminal.tsx` (issue #752). Runs on the bridge-poll
    /// cadence (its bool feeds `repaint_needed`) and once per render
    /// so fixture mounts and test-driven surface writes light the dot
    /// without a poll loop.
    fn sync_terminal_bells(&mut self) -> bool {
        let mut changed = false;
        for t in self.terminals.values() {
            if t.bells.swap(0, Ordering::Relaxed) > 0 {
                t.io.borrow_mut().bell_at = Some(Instant::now());
                changed = true;
            }
            let mut io = t.io.borrow_mut();
            if io
                .bell_at
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(BELL_VISIBLE_MS))
            {
                io.bell_at = None;
                changed = true;
            }
        }
        changed
    }

    /// Pane-link hover sync (issue #751): fire the debounced
    /// `pane.link.resolve` once a probe cell has been stable for
    /// [`LINK_RESOLVE_DEBOUNCE`] (the TS 120 ms `setTimeout`), and clear
    /// installed regions when the probe goes away — pointer leave or a
    /// resolve that found nothing (the `rpc_result` path clears via
    /// `set_link_regions([])`). Returns true when a repaint is needed:
    /// region changes drive the pointer-cursor affordance.
    /// `pub` + `#[doc(hidden)]` like `sync_terminal_colors` — fixture
    /// mounts never reach it through `poll_bridge` (which is live-only),
    /// so tests drive it directly.
    #[doc(hidden)]
    pub fn sync_terminal_links(&mut self) -> bool {
        let mut changed = false;
        for (key, t) in &self.terminals {
            let mut io = t.io.borrow_mut();
            match io.link_probe {
                None => {
                    // `clearLinkHover` — drop installed regions so the
                    // pointer cursor and press suppression both end.
                    if io.link_regions_active {
                        io.link_regions_active = false;
                        let _ = t.surface.borrow_mut().set_link_regions(Vec::new());
                        changed = true;
                    }
                }
                Some(probe) => {
                    if !probe.sent && probe.since.elapsed() >= LINK_RESOLVE_DEBOUNCE {
                        let id = format!(
                            "{}{}",
                            LINK_RESOLVE_PREFIX,
                            crate::pane_terminal::herdr_ui_rpc_id()
                        );
                        t.link.pane_link_resolve(&id, probe.col, probe.row);
                        io.link_probe = Some(LinkProbe { sent: true, ..probe });
                        self.link_resolve_pending
                            .insert(id, (key.clone(), probe.col, probe.row));
                    }
                }
            }
        }
        changed
    }

    /// Route one `rpc_result` for the pane-link ids (issue #751) —
    /// called from `poll_bridge`'s drain for `lnk-res-`/`lnk-act-`
    /// prefixed ids and directly by the `inject_link_result` test hook
    /// (fixture mounts have no bridge drain). Returns true when link
    /// regions changed and a repaint is needed (the pointer-cursor
    /// affordance reads them at render).
    fn handle_link_rpc_result(
        &mut self,
        result: &crate::bridge_host::RpcResultFrame,
    ) -> bool {
        if let Some((key, col, row)) = self.link_resolve_pending.remove(&result.id) {
            if !result.ok {
                return false;
            }
            let Some(payload) = result.result.as_ref() else {
                return false;
            };
            // Staleness guard — the TS `link.token` check: regions only
            // install while the probe cell that asked is still current.
            let current = self.terminals.get(&key).is_some_and(|t| {
                t.io.borrow()
                    .link_probe
                    .is_some_and(|p| p.col == col && p.row == row && p.sent)
            });
            let Some(t) = current.then(|| self.terminals.get(&key)).flatten() else {
                return false;
            };
            let regions = parse_link_regions(payload);
            t.io.borrow_mut().link_regions_active = !regions.is_empty();
            let _ = t.surface.borrow_mut().set_link_regions(regions);
            return true;
        }
        if result.id.starts_with(LINK_ACTIVATE_PREFIX) && result.ok {
            // TS `onLinkPointerUp` → `window.open(url)`; the URL is
            // queued for the poll caller which owns the `Context`.
            if let Some(url) = result
                .result
                .as_ref()
                .and_then(|r| r.get("url"))
                .and_then(Value::as_str)
            {
                if !url.is_empty() {
                    self.link_open_urls.push(url.to_string());
                }
            }
        }
        false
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
        // `visible` only feeds `prune_closed_marks`, which iterates the
        // closed-pane map — almost always empty. Skip building the
        // per-pane key strings when there is nothing to prune
        // (issue #741).
        let has_closed = match &self.data {
            DataSource::Live(b) => !b.closed_panes.is_empty(),
            DataSource::Fixture(f) => !f.closed_panes.is_empty(),
        };
        let visible: HashSet<String> = if has_closed {
            self.model
                .content
                .as_ref()
                .map(|c| {
                    c.canvas
                        .iter()
                        .map(|p| terminal_key(&c.machine, &p.pane_id))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            HashSet::new()
        };
        self.prune_closed_marks(&visible);

        // Detach: keys no longer desired (pane closed, workspace switch,
        // summary downgrade, no-terminal pane).
        let stale: Vec<String> = self
            .terminals
            .keys()
            .filter(|k| !desired.contains_key(*k))
            .cloned()
            .collect();
        // Keys whose pane is closed *in the current canvas* — a detach
        // of one of these is close-caused and must NOT clear the mark
        // (that would resubscribe-loop an `attached client` refusal).
        // Every other detach means the pane left the canvas (workspace
        // switch, pane close, summary downgrade): the TS equivalent is
        // a component unmount, which destroys `closedReason` — so the
        // mark clears and a later return mounts fresh and resubscribes
        // (issue #644). Built only when `stale` is non-empty — the
        // steady-state render pays nothing here (issue #741).
        let closed_keys: HashSet<String> = if stale.is_empty() {
            HashSet::new()
        } else {
            self.model
                .content
                .as_ref()
                .map(|c| {
                    c.canvas
                        .iter()
                        .filter(|p| p.closed)
                        .map(|p| terminal_key(&c.machine, &p.pane_id))
                        .collect()
                })
                .unwrap_or_default()
        };
        for key in stale {
            if let Some(t) = self.terminals.remove(&key) {
                if t.io.borrow().subscribed {
                    t.link.unsubscribe_terminal();
                }
                let _ = t.surface.borrow_mut().dispose();
                // Release the memory-budget registrations with the
                // surface — probes/shedders for a dead pane must not
                // keep counting against the aggregate budget
                // (issue #688).
                if let Some(host) = &mut self.memory_host {
                    t.surface.borrow().unregister_memory(host, &key);
                }
                // Bound the diagnostic ledger: detached panes never
                // come back through `terminal_frames` once evicted, so
                // cap the map instead of growing it for the process
                // lifetime (issue #688).
                if self.detached_outboxes.len() >= DETACHED_OUTBOX_MAX {
                    if let Some(oldest) = self.detached_outboxes.keys().next().cloned() {
                        self.detached_outboxes.remove(&oldest);
                    }
                }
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

        // The find bar dies with its pane's terminal (issue #750): the
        // TS search UI is part of the `PaneTerminal` component, so a
        // detach (workspace switch, pane close, summary downgrade)
        // unmounts it. A stale `find_focus` handle drops window focus
        // to `None`, which the render pass repairs via `refocus_top`.
        if let Some(f) = &self.find {
            if !self.terminals.contains_key(&f.pane) {
                self.find = None;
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
        // Rebuild the ~18-string `SurfaceColors` only when the resolved
        // terminal inputs changed — steady-state renders compare a
        // `Copy` key and reuse the memo (issue #741).
        let key = TerminalColorKey::of(p);
        if self
            .terminal_colors_memo
            .as_ref()
            .is_none_or(|(k, _)| *k != key)
        {
            self.terminal_colors_memo = Some((key, surface_colors(p)));
        }
        let colors = &self.terminal_colors_memo.as_ref().unwrap().1;
        for t in self.terminals.values_mut() {
            if t.colors == *colors {
                continue;
            }
            if t.surface.borrow_mut().set_colors(colors.clone()).is_ok() {
                t.colors = colors.clone();
            }
        }
    }

    /// Push the terminal settings section into every mounted surface —
    /// `set_font`, the scrollback line cap and the copy-on-select
    /// clipboard gate. Compared field-wise per surface so unchanged
    /// settings cost scalar compares, not a `format!` key build +
    /// engine calls (issue #657; alloc-free hot path per issue #741).
    fn sync_terminal_settings(&mut self, cx: &mut Context<Self>) {
        // Borrow the settings section — `self.terminals` is a disjoint
        // field, so the per-render pass allocates nothing until an
        // actual settings change (issue #741).
        let t = &self.settings.terminal;
        // "" resolves the app monospace stack — `None` leaves the
        // surface's configured family (SurfaceConfig default). Kept as
        // `&str` so the unchanged-settings pass allocates nothing; the
        // owned `Option<String>` is materialized only on a real change.
        let family_raw = if t.font_family.trim().is_empty() {
            None
        } else {
            Some(t.font_family.as_str())
        };
        let scrollback = t.scrollback_lines.min(u32::MAX as u64) as u32;
        let copy = t.copy_on_select;
        for term in self.terminals.values_mut() {
            // Resolved-input compare — allocations happen only on an
            // actual settings change.
            if term.settings_applied.as_ref().is_some_and(|a| {
                a.font_family.as_deref() == family_raw
                    && a.font_size_bits == t.font_size.to_bits()
                    && a.line_height_bits == t.line_height.map(f64::to_bits)
                    && a.scrollback == scrollback
                    && a.copy_on_select == copy
            }) {
                continue;
            }
            let family = family_raw.map(str::to_string);
            let mut surface = term.surface.borrow_mut();
            // `Some(t.line_height)` — `None` inside means "auto"
            // (measure the font), matching the TS `lineHeight: null`.
            let font_ok = surface
                .set_font(family.clone(), Some(t.font_size), Some(t.line_height))
                .is_ok();
            let scroll_ok = surface.set_scrollback(scrollback).is_ok();
            drop(surface);
            if font_ok && scroll_ok {
                self.settings_pushes += 1;
                let _ = term.view.update(cx, |v, _| v.set_clipboard(copy));
                term.settings_applied = Some(AppliedSettings {
                    font_family: family,
                    font_size_bits: t.font_size.to_bits(),
                    line_height_bits: t.line_height.map(f64::to_bits),
                    scrollback,
                    copy_on_select: copy,
                });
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
        // Forensics attach ledger (issue #715): subscribe/unsubscribe
        // and `pane.scroll` RPC sends record against the shared probe.
        link.forensics = Some(self.forensics.clone());
        let io = Rc::new(RefCell::new(PaneIo::new(&link, scroll)));
        io.borrow_mut().last_writable = link.writable();
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let bells = Arc::new(std::sync::atomic::AtomicU64::new(0));
        // Construction-time scrollback cap — the TS `PaneTerminal`
        // always passes `scrollbackLines`, so the native session gets
        // the line cap AND the paired byte cap at open, not only after
        // the first settings sync (issue #713).
        let scrollback_lines =
            self.settings.terminal.scrollback_lines.min(u32::MAX as u64) as u32;
        let view = create_terminal_view(
            terminal_id,
            p,
            &io,
            &link,
            &replies,
            &bells,
            scrollback_lines,
            cx,
        );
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
                bells,
                outbox,
                colors: surface_colors(p),
                settings_applied: None,
            },
        );
    }

    /* ------------------------- test/diagnostic accessors --------------- */

    /// Successful `set_font`/`set_scrollback` pushes since mount —
    /// unchanged settings must not move this counter (issue #741).
    #[doc(hidden)]
    pub fn terminal_settings_pushes(&self) -> u64 {
        self.settings_pushes
    }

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

    /// The session's applied scrollback limits `(lines, bytes)` for one
    /// pane — diagnostics/tests asserting the construction-time cap
    /// pair (issue #713). `None` when unmounted.
    pub fn terminal_scrollback(
        &self,
        machine: &str,
        pane_id: &str,
    ) -> Option<(Option<u32>, Option<u64>)> {
        let key = terminal_key(machine, pane_id);
        let t = self.terminals.get(&key)?;
        let mut s = t.surface.borrow_mut();
        Some(s.with_session(|sess| {
            (sess.scrollback_lines(), sess.scrollback_bytes_cap())
        }))
    }

    /// MemoryHost diagnostics JSON (budget/watchdog state) — `None`
    /// when the platform cannot report RAM.
    pub fn memory_diagnostics_json(&self) -> Option<serde_json::Value> {
        self.memory_host
            .as_ref()
            .and_then(|h| h.diagnostics_json().ok())
    }

    /// Stall-forensics probe handle (issue #715) — the native analogue
    /// of `window.__herdrT3Diag`: tests/harnesses drive `heartbeat`,
    /// `dump_json` and `write_dump` through it. Read-only diagnostics;
    /// nothing here gates app behavior.
    pub fn forensics(&self) -> Arc<Mutex<Forensics>> {
        self.forensics.clone()
    }

    /// Forensics dump as JSON — the `__herdrT3Diag.dump()` analogue,
    /// reachable alongside `memory_diagnostics_json` for diagnostics
    /// surfaces. Does not write the log file (use
    /// [`Forensics::write_dump`] for that).
    pub fn forensics_diagnostics_json(&self) -> serde_json::Value {
        self.forensics.lock().unwrap().dump_json("manual")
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

    /// Whether resolved pane-link regions are installed on one pane's
    /// surface — the pointer-cursor/press-suppression state (issue
    /// #751). `false` when unmounted.
    #[doc(hidden)]
    pub fn terminal_link_hover_active(&self, machine: &str, pane_id: &str) -> bool {
        let key = terminal_key(machine, pane_id);
        self.terminals
            .get(&key)
            .is_some_and(|t| t.surface.borrow().link_hover_active())
    }

    /// Test hook — feed a pane-link hover probe into the pane's
    /// debounce state (issue #751): the `on_link_probe` handler's data
    /// path without synthesizing pointer events.
    #[doc(hidden)]
    pub fn inject_link_probe(
        &mut self,
        machine: &str,
        pane_id: &str,
        cell: Option<(i64, i64)>,
    ) {
        let key = terminal_key(machine, pane_id);
        if let Some(t) = self.terminals.get(&key) {
            t.io.borrow_mut().set_link_probe(cell);
        }
    }

    /// Test hook — feed one `rpc_result` through the pane-link routing
    /// (fixture mounts have no bridge drain), the
    /// `inject_dialog_result` counterpart (issue #751).
    #[doc(hidden)]
    pub fn inject_link_result(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let frame = crate::bridge_host::RpcResultFrame {
            id: id.to_string(),
            machine: String::new(),
            ok,
            result,
            error: None,
        };
        self.handle_link_rpc_result(&frame);
        cx.notify();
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

    /* ----------------- notices + bell (issue #752) ---------------------- */

    /// Stored notices, oldest first — the `getNotices` port for
    /// tests/diagnostics.
    pub fn notices(&self) -> &[Notice] {
        self.notice_store.notices()
    }

    /// `dismissNotice` — remove one toast and repaint.
    pub fn dismiss_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        self.notice_store.dismiss(id);
        cx.notify();
    }

    /// Force the notice auto-dismiss sweep — live hosts get it on the
    /// bridge-poll cadence; fixtures/tests call this directly. Returns
    /// how many notices expired.
    pub fn expire_notices(&mut self) -> usize {
        self.notice_store.expire(Instant::now())
    }

    /// Whether the pane's 900 ms BEL dot is lit — the test/diagnostic
    /// read of `PaneTerminal::bell_active`.
    pub fn pane_bell_active(&self, machine: &str, pane_id: &str) -> bool {
        self.terminals
            .get(&terminal_key(machine, pane_id))
            .map(|t| t.bell_active())
            .unwrap_or(false)
    }

    /// Test/diagnostic injection: replace one machine's snapshot and
    /// rebuild — fixture mounts drive attention diffs through this the
    /// way live hosts receive snapshots via the bridge (`inject_*`
    /// parity with `inject_terminal_closed`).
    pub fn inject_snapshot(
        &mut self,
        machine: &str,
        snapshot: SessionSnapshot,
        cx: &mut Context<Self>,
    ) {
        match &mut self.data {
            DataSource::Live(b) => {
                b.snapshots.insert(machine.to_string(), snapshot);
            }
            DataSource::Fixture(f) => {
                f.snapshots.insert(machine.to_string(), snapshot);
            }
        }
        self.rebuild_model();
        cx.notify();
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
        // Attention notices (issue #752): diff each machine's latest
        // snapshot against the tracker's previous agents — the
        // `observeSnapshotAttention` wiring from App.tsx. Runs on every
        // rebuild (snapshot pushes AND selection changes); unchanged
        // snapshots produce no drafts because dedupe keys on
        // (pane, status, seq). First snapshot per machine is a
        // baseline and never notifies.
        let mut drafts = Vec::new();
        {
            let index = self.worktrees.index();
            for (machine, snap) in snapshots.iter() {
                // `machineLabel` in the TS sink: the registry label
                // only — no fallback to the raw id (joinParts drops
                // absent parts, nothing is fabricated).
                let label = machines
                    .iter()
                    .find(|m| m.id.as_deref() == Some(machine.as_str()))
                    .and_then(|m| m.label.clone())
                    .filter(|l| !l.trim().is_empty());
                drafts.extend(self.attention.observe(
                    machine,
                    snap,
                    index,
                    label.as_deref(),
                ));
            }
        }
        for draft in drafts {
            self.notice_store.push(draft);
        }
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

    /// The plugin `platforms` id this machine's OS maps to (issue
    /// #687): the build host for `local`, the machine's reported
    /// `MachineInfo.os` (herdr ssh-metadata) for remotes — `None` while
    /// unknown, keeping the platform verdict undecided rather than
    /// guessing.
    fn host_platform(&self, machine: &str) -> Option<&'static str> {
        if machine == LOCAL_MACHINE {
            return Some(plugins::local_platform_id());
        }
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        machines
            .iter()
            .find(|m| m.id.as_deref() == Some(machine))
            .and_then(|m| m.os.as_deref())
            .and_then(plugins::platform_id_for_os)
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
        self.persist_save();
        self.sync_plugins();
        cx.notify();
    }

    pub fn toggle_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugin_panel_open = !self.plugin_panel_open;
        self.persist_save();
        if self.plugin_panel_open {
            self.sync_plugins();
        }
        cx.notify();
    }

    pub fn close_plugins(&mut self, cx: &mut Context<Self>) {
        self.plugin_panel_open = false;
        self.persist_save();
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

    /// Args draft text for one command's field (empty until edited).
    fn plugin_args_draft(&self, plugin_id: &str, command: &str) -> &str {
        self.plugin_args_drafts
            .get(&(plugin_id.to_string(), command.to_string()))
            .map(String::as_str)
            .unwrap_or("")
    }

    /// `plugin_args_draft` parsed to argv — whitespace-separated, the
    /// same simple form a shell-less field can honestly offer (quoted
    /// args with spaces are a dedicated surface's job, not this
    /// generic field's).
    fn plugin_args_argv(&self, plugin_id: &str, command: &str) -> Vec<String> {
        self.plugin_args_draft(plugin_id, command)
            .split_whitespace()
            .map(str::to_string)
            .collect()
    }

    /// Focus one command's args field — subsequent keystrokes edit its
    /// draft until Enter (run) or Esc (release) via
    /// [`Self::handle_plugin_args_key`].
    fn focus_plugin_args(
        &mut self,
        plugin_id: String,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.plugin_args_active = Some((plugin_id, command));
        let fh = self.plugin_args_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    /// Keystrokes while an args field is focused (issue #716): text
    /// edits the draft, Enter runs the command with the parsed argv,
    /// Esc releases focus back to the pane terminal. Every handled
    /// key stops propagation so the shell chords and the terminal
    /// never also see it — the DOM `isEditableTarget` analogue.
    fn handle_plugin_args_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((plugin_id, command)) = self.plugin_args_active.clone() else {
            return;
        };
        let ks = &event.keystroke;
        match ks.key.as_str() {
            "escape" => {
                self.plugin_args_active = None;
                // Hand typing back to the pane terminal like a dialog
                // close does — deferred so the mounted view is found.
                self.arm_refocus(true);
                self.refocus_top(window);
            }
            "enter" => {
                let argv = self.plugin_args_argv(&plugin_id, &command);
                self.run_plugin_command(plugin_id, command, argv, cx);
                // Focus stays on the field — the running/result state
                // renders under it and Enter re-runs with edits.
            }
            "backspace" => {
                let key = (plugin_id, command);
                if let Some(draft) = self.plugin_args_drafts.get_mut(&key) {
                    draft.pop();
                }
            }
            _ => {
                if let Some(c) = &ks.key_char {
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        let key = (plugin_id, command);
                        self.plugin_args_drafts
                            .entry(key)
                            .or_default()
                            .push_str(c);
                    }
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Run one advertised plugin command — `plugin_call` carrying the
    /// field's parsed `args` (empty argv keeps the field off the wire,
    /// matching the no-arg form). Commands needing arguments the field
    /// cannot express answer `usage`/contract errors, surfaced
    /// verbatim in the panel.
    pub fn run_plugin_command(
        &mut self,
        plugin_id: String,
        command: String,
        args: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let machine = self.plugin_machine();
        if let Some(frame) = self.plugins.begin_call(&machine, &plugin_id, &command, &args, None) {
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
        Some(plugins::plugin_verdict(
            &entry,
            self.machine_version(machine).as_deref(),
            self.host_platform(machine),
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

    /// RPC invocations recorded by fixture mounts (see
    /// [`FixtureData::rpc_requests`]); empty on live hosts.
    pub fn rpc_requests(&self) -> Vec<serde_json::Value> {
        match &self.data {
            DataSource::Fixture(f) => f.rpc_requests.clone(),
            DataSource::Live(_) => Vec::new(),
        }
    }

    /// Uncorrelated client frames recorded by fixture mounts (see
    /// [`FixtureData::client_frames`]); empty on live hosts.
    pub fn client_frames(&self) -> Vec<serde_json::Value> {
        match &self.data {
            DataSource::Fixture(f) => f.client_frames.clone(),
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
        // Forensics navigation marker (issue #715) — the `noteNavigate`
        // analogue; target is metadata only, never payload.
        self.forensics.lock().unwrap().note_navigate(&format!(
            "{machine}/{workspace_id}"
        ));
        let prev_machine = std::mem::replace(&mut self.selected_machine, machine.clone());
        self.selected_workspace = Some(workspace_id.clone());
        self.sidebar_open = true;
        self.persist_save();
        if let DataSource::Live(bridge) = &self.data {
            bridge.select_workspace(&machine, &workspace_id, &prev_machine);
        }
        // `select_workspace` issues `machine_select` only when crossing
        // machines — record the declaration only then, or the poll
        // declaration would be suppressed without a frame ever sent
        // (issue #705).
        if machine != prev_machine {
            self.declared_machine = Some(machine.clone());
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
        self.forensics
            .lock()
            .unwrap()
            .note_navigate(&format!("{machine}/-"));
        if let DataSource::Live(bridge) = &self.data {
            let _ = bridge.send_client_frame(serde_json::json!({
                "type": "machine_select",
                "machine": machine,
            }));
        }
        self.selected_machine = machine.clone();
        self.declared_machine = Some(machine);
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

    /// `tab.close` from the tab-strip × affordance (issue #745) — the
    /// same frame the palette `CloseTab` row and the TS tab context
    /// menu issue. Fixture mounts record it in `rpc_requests`.
    fn close_tab(&mut self, machine: String, tab_id: String, cx: &mut Context<Self>) {
        self.bridge_rpc_mut(
            &machine,
            "tab.close",
            serde_json::json!({ "tab_id": tab_id }),
        );
        cx.notify();
    }

    /// `tab.create` from the tab-strip "+" affordance — the TS
    /// `HeaderIconButton` "New tab" (`tab.create {workspace_id,
    /// focus: true}`).
    fn new_tab(&mut self, machine: String, workspace_id: String, cx: &mut Context<Self>) {
        if workspace_id.is_empty() {
            return;
        }
        self.bridge_rpc_mut(
            &machine,
            "tab.create",
            serde_json::json!({ "workspace_id": workspace_id, "focus": true }),
        );
        // TS `requestFocusHandoff` on New tab — the pushed snapshot
        // marks the new pane focused; hand window focus to it (issue
        // #435).
        self.arm_refocus(true);
        cx.notify();
    }

    /// Agent shelf row click (issue #729) — the TS `AgentRow`
    /// `focusAgent`: select the agent's workspace when it is not the
    /// shown one (`pane.focus` itself resolves across tabs and
    /// workspaces in herdr), send `pane.focus`, then focus the mounted
    /// terminal surface when the pane is already on the canvas. A
    /// just-switched workspace mounts its terminals on the next render,
    /// so the window-focus half is best-effort — the server-side focus
    /// is the part that must not be skipped.
    fn focus_agent_row(
        &mut self,
        machine: String,
        workspace_id: Option<String>,
        pane_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = pane_id.filter(|p| !p.is_empty()) else {
            return;
        };
        let workspace_id = workspace_id.filter(|w| !w.is_empty());
        let on_other_workspace = workspace_id
            .as_deref()
            .is_some_and(|w| Some(w) != self.selected_workspace.as_deref());
        if machine != self.selected_machine || on_other_workspace {
            if let Some(ws) = workspace_id.clone() {
                self.select_workspace(machine.clone(), ws, cx);
            } else if machine != self.selected_machine {
                self.select_machine(machine.clone(), cx);
            }
        }
        self.focus_pane(pane_id.clone(), cx);
        // Window focus on the mounted terminal — same lookup
        // `parity_focus_pane` uses (the `machine:pane_id` key split is
        // ambiguous when pane ids contain ':', so match the suffix).
        let suffix = format!(":{pane_id}");
        let key = self
            .terminals
            .keys()
            .find(|k| k.as_str() == pane_id || k.ends_with(&suffix))
            .cloned();
        if let Some(t) = key.and_then(|k| self.terminals.get(&k)) {
            let fh = t.view.read(cx).focus_handle();
            window.focus(&fh);
        }
        // TS `AgentRow` always pairs the focus RPCs with
        // `requestFocusHandoff` — arm the deferred pass so a pane that
        // is not mounted yet still receives window focus once the
        // pushed snapshot lands (issue #435).
        self.arm_refocus(true);
    }

    /* --------------------- agents shelves (#418) ----------------------- */

    /// Effective expansion flag for one shelf — the persisted value
    /// when present, else the per-section default (Attention open,
    /// the rest collapsed; the TS `agentShelves` initializer).
    fn agent_shelf_expanded(&self, section: AgentSection) -> bool {
        self.agent_shelf_expanded
            .get(&section)
            .copied()
            .unwrap_or_else(|| agent_shelf_default_expanded(section))
    }

    /// Effective disclosure limit — session-scoped like T3's
    /// `settledTail`; starts at the section's initial window.
    fn agent_shelf_limit(&self, section: AgentSection) -> usize {
        self.agent_shelf_limits
            .get(&section)
            .copied()
            .unwrap_or_else(|| agent_shelf_initial_limit(section))
    }

    /// `toggleAgentShelf` — flip the section's expansion and persist
    /// it under `herdr-t3:sidebar:agents:<section>`.
    fn toggle_agent_shelf(&mut self, section: AgentSection, cx: &mut Context<Self>) {
        let next = !self.agent_shelf_expanded(section);
        self.agent_shelf_expanded.insert(section, next);
        self.persist_save();
        cx.notify();
    }

    /// `showMoreShelfRows` — reveal one more page for the section.
    /// Session-scoped: collapsing the shelf resets nothing because
    /// the limit only matters while expanded (TS parity).
    fn show_more_agent_shelf(&mut self, section: AgentSection, cx: &mut Context<Self>) {
        let limit = self.agent_shelf_limit(section) + agent_shelf_page(section);
        self.agent_shelf_limits.insert(section, limit);
        cx.notify();
    }

    /* ------------------------ hover cards (#754) ----------------------- */

    /// `on_hover` entry/exit for an Agents-shelf row. Exit only clears
    /// when the open card is *this* row's — GPUI does not guarantee
    /// enter/leave ordering across adjacent rows, so an unconditional
    /// clear could race a sibling's enter.
    fn set_agent_hover_card(
        &mut self,
        machine: &str,
        pane_id: &Option<String>,
        hovered: bool,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.hover_card = Some(HoverCard::Agent {
                machine: machine.to_string(),
                pane_id: pane_id.clone(),
                pos,
            });
        } else if matches!(
            &self.hover_card,
            Some(HoverCard::Agent { machine: m, pane_id: p, .. })
                if m == machine && p == pane_id
        ) {
            self.hover_card = None;
        }
        cx.notify();
    }

    /// `on_hover` entry/exit for a canvas pane body — same contract as
    /// [`Self::set_agent_hover_card`].
    fn set_pane_hover_card(
        &mut self,
        machine: &str,
        pane_id: &str,
        hovered: bool,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            self.hover_card = Some(HoverCard::Pane {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
                pos,
            });
        } else if matches!(
            &self.hover_card,
            Some(HoverCard::Pane { machine: m, pane_id: p, .. })
                if m == machine && p == pane_id
        ) {
            self.hover_card = None;
        }
        cx.notify();
    }

    /// Render the open hover card — resolves its identity against the
    /// live model each pass (content is never cached, so a renamed or
    /// removed row simply repaints or disappears). `None` while no
    /// card is open or its target left the model.
    fn render_hover_card(&self, p: &Palette, window: &Window) -> Option<gpui::AnyElement> {
        let card = self.hover_card.as_ref()?;
        let multi_machine = self.model.sidebar.len() > 1;
        // Estimated heights for bottom-flip clamping — generous
        // upper bounds so the card never overflows the viewport.
        let (pos, content, est_h) = match card {
            HoverCard::Agent {
                machine,
                pane_id,
                pos,
            } => {
                let row = self
                    .model
                    .agents
                    .iter()
                    .flat_map(|s| s.rows.iter())
                    .find(|r| &r.machine == machine && &r.pane_id == pane_id)?;
                let model = cards::agent_card(row, multi_machine);
                let content = self.agent_card_body(p, &model);
                (*pos, content, 190.0_f32)
            }
            HoverCard::Pane {
                machine,
                pane_id,
                pos,
            } => {
                let content_model = self
                    .model
                    .content
                    .as_ref()
                    .filter(|c| &c.machine == machine)?;
                let pane = content_model
                    .canvas
                    .iter()
                    .find(|pn| &pn.pane_id == pane_id)?;
                let machine_label = multi_machine.then(|| {
                    self.model
                        .sidebar
                        .iter()
                        .map(|g| &g.machine)
                        .find(|m| m.id == *machine)
                        .map(|m| m.label.clone())
                        .unwrap_or_else(|| machine.clone())
                });
                let tab_title = pane.info.tab_id.as_deref().and_then(|tid| {
                    content_model
                        .tabs
                        .iter()
                        .find(|t| t.tab_id == tid)
                        .map(|t| t.title.clone())
                });
                // `relatedAgents` consumes the same AgentRow projection
                // the shelves render — cloned once per card render
                // (shelves are small; the borrow would otherwise tangle
                // with `pane`'s borrow of `content_model`).
                let agent_rows: Vec<crate::model::AgentRow> = self
                    .model
                    .agents
                    .iter()
                    .flat_map(|s| s.rows.iter().cloned())
                    .collect();
                let model = cards::pane_card(
                    pane,
                    machine_label.as_deref(),
                    &content_model.title,
                    tab_title.as_deref(),
                    &agent_rows,
                );
                let content = self.pane_card_body(p, &model);
                (*pos, content, 300.0_f32)
            }
        };
        Some(self.hover_card_frame(p, window, pos, est_h, content))
    }

    /// Shared card chrome — floating panel at the cursor, clamped into
    /// the viewport (flips left/up near edges). Deliberately no `id`,
    /// no `occlude`: the card never intercepts input (the TS tooltip
    /// is `pointer-events-none` in the same situations).
    fn hover_card_frame(
        &self,
        p: &Palette,
        window: &Window,
        pos: Point<Pixels>,
        est_height: f32,
        content: gpui::AnyElement,
    ) -> gpui::AnyElement {
        const CARD_W: f32 = 300.0;
        const EDGE: f32 = 8.0;
        let viewport = window.viewport_size();
        let mut left = pos.x + px(14.0);
        if left + px(CARD_W) > viewport.width - px(EDGE) {
            // Flip to the cursor's left when the right side lacks room.
            left = pos.x - px(CARD_W + 14.0);
        }
        if left < px(EDGE) {
            left = px(EDGE);
        }
        let mut top = pos.y + px(18.0);
        if top + px(est_height) > viewport.height - px(EDGE) {
            top = pos.y - px(est_height + 12.0);
        }
        if top < px(EDGE) {
            top = px(EDGE);
        }
        div()
            .absolute()
            .left(left)
            .top(top)
            .w(px(CARD_W))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.popover)
                    .shadow_lg()
                    .child(content),
            )
            .into_any_element()
    }

    /// `AgentHoverCard` body — title + detail lines, T3 tooltip-card
    /// metrics (text-xs ≈ 12px, muted rows).
    fn agent_card_body(&self, p: &Palette, model: &cards::AgentCard) -> gpui::AnyElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.foreground)
                    .child(model.title.clone()),
            );
        for line in &model.lines {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child(line.clone()),
            );
        }
        body.into_any_element()
    }

    /// `PaneContextCard` body — title, workspace subtitle, identity
    /// fields (`label` muted / `value` foreground, the dialog's row
    /// shape) and the related-agents preview.
    fn pane_card_body(&self, p: &Palette, model: &cards::PaneCard) -> gpui::AnyElement {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(12.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.foreground)
                    .child(model.title.clone()),
            );
        if let Some(subtitle) = &model.subtitle {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(subtitle.clone()),
            );
        }
        let mut fields = div().flex().flex_col().gap(px(3.0));
        for f in &model.fields {
            fields = fields.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(88.0))
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(f.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(11.0))
                            .text_color(p.foreground)
                            .child(f.value.clone()),
                    ),
            );
        }
        body = body.child(fields);
        if !model.agents.is_empty() {
            let mut agents = div().flex().flex_col().gap(px(2.0)).pt(px(2.0));
            for line in &model.agents {
                agents = agents.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(line.clone()),
                );
            }
            body = body.child(agents);
        }
        body.into_any_element()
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
        self.arm_refocus(true);
        self.refocus_top(window);
        cx.notify();
    }

    /// Live-only RPC — fixture mounts have no bridge, so mutating
    /// actions record the request for tests (`FixtureData::
    /// rpc_requests`) instead of sending it anywhere.
    fn bridge_rpc(&self, machine: &str, method: &str, params: serde_json::Value) {
        match &self.data {
            DataSource::Live(bridge) => {
                let _ = bridge.rpc(machine, method, params);
            }
            DataSource::Fixture(_) => {
                // `&self` cannot mutate the fixture — recording happens
                // in `bridge_rpc_mut` callers that hold `&mut self`.
            }
        }
    }

    /// `bridge_rpc` for `&mut self` callers — identical wire shape,
    /// plus fixture recording. Kept separate so read-only call sites
    /// (`render_*` helpers holding `&self`) keep the honest no-op.
    fn bridge_rpc_mut(&mut self, machine: &str, method: &str, params: serde_json::Value) {
        match &mut self.data {
            DataSource::Live(bridge) => {
                let _ = bridge.rpc(machine, method, params);
            }
            DataSource::Fixture(f) => {
                // Same envelope `BridgeHost::rpc` puts on the wire
                // (`{type:"rpc", method, params, machine}`), minus the
                // request id — tests correlate on method+params.
                f.rpc_requests.push(serde_json::json!({
                    "type": "rpc",
                    "method": method,
                    "params": params,
                    "machine": machine,
                }));
            }
        }
    }

    /// `tab.move` drop commit (issue #749) — the `TabStrip.tsx`
    /// `onDrop` port: `insert_index` is a *pre-removal* insertion
    /// point and adjacent drops are no-ops (`drag::move_insert_index`).
    /// `side` comes from the last `on_drag_move` hover; a stale or
    /// mismatched hover falls back to `before`, the same default the
    /// TS `wsDrop?.key === key ? side : "before"` guard takes.
    fn commit_tab_drop(&mut self, dragged_tab_id: &str, target_tab_id: &str) {
        let Some(content) = &self.model.content else {
            return;
        };
        let tabs = &content.tabs;
        let (Some(from), Some(target)) = (
            tabs.iter().position(|t| t.tab_id == dragged_tab_id),
            tabs.iter().position(|t| t.tab_id == target_tab_id),
        ) else {
            return;
        };
        let side = self
            .tab_drag_hover
            .as_ref()
            .filter(|h| h.id == target_tab_id)
            .map(|h| h.side)
            .unwrap_or(DropSide::Before);
        let Some(insert_index) = drag::move_insert_index(from, target, side) else {
            return;
        };
        let machine = content.machine.clone();
        self.bridge_rpc_mut(
            &machine,
            "tab.move",
            serde_json::json!({
                "tab_id": dragged_tab_id,
                "insert_index": insert_index,
            }),
        );
    }

    /// `workspace.move` drop commit (issue #749) — the
    /// `WorkspaceSidebar.tsx` `onDrop` port. Reorder is scoped to the
    /// dragged workspace's own machine (`wsDrag.machine !==
    /// machineId` upstream, enforced earlier by `can_drop`); the
    /// ordered id list is that machine's sidebar group order — the
    /// TS `orderedIds` flat-mode equivalent.
    fn commit_workspace_drop(&mut self, drag: &WorkspaceDrag, target_workspace_id: &str) {
        let Some(group) = self
            .model
            .sidebar
            .iter()
            .find(|g| g.machine.id == drag.machine)
        else {
            return;
        };
        let ids: Vec<&str> = group
            .workspaces
            .iter()
            .map(|r| r.workspace_id.as_str())
            .collect();
        let (Some(from), Some(target)) = (
            ids.iter().position(|id| *id == drag.workspace_id),
            ids.iter().position(|id| *id == target_workspace_id),
        ) else {
            return;
        };
        let side = self
            .workspace_drag_hover
            .as_ref()
            .filter(|h| h.id == target_workspace_id)
            .map(|h| h.side)
            .unwrap_or(DropSide::Before);
        let Some(insert_index) = drag::move_insert_index(from, target, side) else {
            return;
        };
        self.bridge_rpc_mut(
            &drag.machine,
            "workspace.move",
            serde_json::json!({
                "workspace_id": drag.workspace_id,
                "insert_index": insert_index,
            }),
        );
    }

    /// `pane.swap` drop commit (issue #749) — the `WorkspaceCanvas.tsx`
    /// `onDrop` port: explicit `source_pane_id`/`target_pane_id`
    /// (herdr's `PaneSwapParams` explicit mode, distinct from the
    /// palette's directional `pane_id`+`direction` form).
    fn commit_pane_swap(&mut self, source_pane_id: &str, target_pane_id: &str) {
        let Some(content) = &self.model.content else {
            return;
        };
        if !content.can_drag_panes {
            return;
        }
        let machine = content.machine.clone();
        self.bridge_rpc_mut(
            &machine,
            "pane.swap",
            serde_json::json!({
                "source_pane_id": source_pane_id,
                "target_pane_id": target_pane_id,
            }),
        );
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
        // Machine selection navigates to the machine's focused
        // workspace — the TS route change requests the same handoff
        // (issue #435).
        self.arm_refocus(true);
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
            PaletteCommand::ToggleSidebar => {
                self.sidebar_open = !self.sidebar_open;
                self.persist_save();
            }
            PaletteCommand::OpenGoto => self.open_goto(window, cx),
            PaletteCommand::OpenSettings => self.open_settings(window, cx),
            PaletteCommand::SetAppearance { mode } => {
                self.appearance = *mode;
                self.persist_save();
            }
            PaletteCommand::SelectWorkspace {
                machine,
                workspace_id,
            } => {
                // TS reaches the handoff through the route change; arm
                // it directly here. Re-selecting the shown workspace
                // resolves immediately — herdr's focus does not move.
                let already = self.selected_machine == *machine
                    && self.selected_workspace.as_deref() == Some(workspace_id.as_str());
                self.select_workspace(machine.clone(), workspace_id.clone(), cx);
                self.arm_refocus(!already);
            }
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
                self.arm_refocus(true);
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
            PaletteCommand::SplitDown { pane_id } => {
                if let Some(pane_id) = pane_id {
                    self.bridge_rpc(
                        &content_machine,
                        "pane.split",
                        serde_json::json!({
                            "direction": "down",
                            "target_pane_id": pane_id,
                            "focus": true,
                        }),
                    );
                }
            }
            PaletteCommand::ClosePane { pane_id } => {
                if let Some(pane_id) = pane_id {
                    self.bridge_rpc(
                        &content_machine,
                        "pane.close",
                        serde_json::json!({ "pane_id": pane_id }),
                    );
                }
            }
            PaletteCommand::CloseTab { tab_id } => {
                self.bridge_rpc(
                    &content_machine,
                    "tab.close",
                    serde_json::json!({ "tab_id": tab_id }),
                );
            }
            PaletteCommand::RenamePane {
                pane_id,
                label,
                machine,
            } => self.open_rename(
                RenameKind::Pane,
                pane_id.clone(),
                label.clone(),
                machine.clone(),
                window,
                cx,
            ),
            PaletteCommand::RenameTab {
                tab_id,
                label,
                machine,
            } => self.open_rename(
                RenameKind::Tab,
                tab_id.clone(),
                label.clone(),
                machine.clone(),
                window,
                cx,
            ),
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
            // Dialog suite (issue #667) — palette is the entry point
            // until pane context menus / the right panel land.
            PaletteCommand::PaneDetails { pane_id }
            | PaletteCommand::PaneMessage { pane_id }
            | PaletteCommand::PaneCopy { pane_id }
            | PaletteCommand::OpenGit { pane_id } => {
                let pane = self
                    .model
                    .content
                    .as_ref()
                    .and_then(|c| c.canvas.iter().find(|p| &p.pane_id == pane_id))
                    .cloned();
                if let Some(pane) = pane {
                    match &action.command {
                        PaletteCommand::PaneDetails { .. } => {
                            self.open_pane_details(&pane, window)
                        }
                        PaletteCommand::PaneMessage { .. } => {
                            self.open_pane_message(&pane, window)
                        }
                        PaletteCommand::PaneCopy { .. } => self.open_pane_copy(&pane, window),
                        PaletteCommand::OpenGit { .. } => self.open_git_dialog(&pane, window),
                        _ => unreachable!(),
                    }
                }
            }
            PaletteCommand::OpenWorktrees => self.open_worktrees_dialog(window),
            PaletteCommand::OpenConversations => {
                let machine = self
                    .model
                    .content
                    .as_ref()
                    .map(|c| c.machine.clone())
                    .unwrap_or_else(|| self.model.selected_machine.clone());
                self.open_conversations_dialog(&machine, window);
            }
            PaletteCommand::OpenUsage => {
                let machine = self
                    .model
                    .content
                    .as_ref()
                    .map(|c| c.machine.clone())
                    .unwrap_or_else(|| self.model.selected_machine.clone());
                self.open_usage_dialog(&machine, window);
            }
            PaletteCommand::OpenHandoffs => {
                let machine = self
                    .model
                    .content
                    .as_ref()
                    .map(|c| c.machine.clone())
                    .unwrap_or_else(|| self.model.selected_machine.clone());
                self.open_handoffs_dialog(&machine, window);
            }
            PaletteCommand::OpenPlugins => self.open_plugins(cx),
            PaletteCommand::TogglePluginsPanel => self.toggle_plugins(cx),
        }
        self.rebuild_model();
        // `refocusPane` rows: the TS handler defers
        // `focusPaneTerminal()` via setTimeout(0) so the pushed
        // snapshot marks the new focused pane first — the render pass
        // retries until that pane's terminal is mounted (issue #657).
        if action.refocus_pane {
            self.arm_refocus(true);
        }
        self.refocus_top(window);
        cx.notify();
    }

    /* -------------------- context menus (issue #748) ------------------- */

    /// Test hook: whether the right-click context menu is open.
    pub fn context_menu_open(&self) -> bool {
        self.context_menu.is_some()
    }

    /// Test hook: the open menu's item ids in render order —
    /// `""` for separators (mirrors `palette_row_ids`).
    pub fn context_menu_item_ids(&self) -> Vec<String> {
        self.context_menu
            .as_ref()
            .map(|m| m.items.iter().map(|i| i.id.to_string()).collect())
            .unwrap_or_default()
    }

    /// Shared open path: clamp the cursor anchor into the viewport
    /// (estimated panel footprint — the real height settles on the
    /// next frame), store the items, take keyboard focus like the
    /// other overlays.
    fn show_context_menu(
        &mut self,
        items: Vec<ContextMenuItem>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        // Estimated footprint for clamping: ~230px wide, 30px rows +
        // padding. A slight overshoot at the bottom edge is acceptable
        // — the panel never scrolls.
        const EST_W: f32 = 240.0;
        let est_h = 12.0 + items.len() as f32 * 30.0;
        let vp = window.viewport_size();
        let x = f32::from(position.x)
            .max(0.0)
            .min(f32::from(vp.width) - EST_W)
            .max(0.0);
        let y = f32::from(position.y)
            .max(0.0)
            .min(f32::from(vp.height) - est_h)
            .max(0.0);
        self.context_menu = Some(ContextMenuState {
            position: gpui::point(px(x), px(y)),
            items,
            index: 0,
        });
        let fh = self.context_menu_focus.clone();
        window.focus(&fh);
        // The shell root's `track_focus` auto-focus listener runs later
        // in the same mouse-down bubble and would steal focus straight
        // back (any MouseDownEvent, any button) unless the event is
        // marked handled — `prevent_default` is that mark.
        window.prevent_default();
        cx.notify();
    }

    /// Right-click on a sidebar machine-group header — items come from
    /// the *current* model row, not the render-time clone, so a stale
    /// snapshot never offers an action for a vanished machine.
    fn open_machine_context_menu(
        &mut self,
        machine_id: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self
            .model
            .sidebar
            .iter()
            .find(|g| g.machine.id == machine_id)
        else {
            return;
        };
        let items = context_menu::machine_menu(&group.machine);
        self.show_context_menu(items, position, window, cx);
    }

    /// Right-click on a sidebar workspace row.
    fn open_workspace_context_menu(
        &mut self,
        machine_id: String,
        workspace_id: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self
            .model
            .sidebar
            .iter()
            .find(|g| g.machine.id == machine_id)
            .and_then(|g| {
                g.workspaces
                    .iter()
                    .find(|w| w.workspace_id == workspace_id)
            })
        else {
            return;
        };
        let items = context_menu::workspace_menu(row);
        self.show_context_menu(items, position, window, cx);
    }

    /// Right-click on a tab-strip pill — the strip only renders the
    /// content workspace's tabs, so the menu's machine is the content
    /// machine.
    fn open_tab_context_menu(
        &mut self,
        tab_id: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(content) = self.model.content.as_ref() else {
            return;
        };
        let Some(index) = content
            .tabs
            .iter()
            .position(|t| t.tab_id == tab_id)
        else {
            return;
        };
        let items = context_menu::tab_menu(content, &content.tabs[index], index);
        self.show_context_menu(items, position, window, cx);
    }

    /// Outside press / Esc — the menu is non-modal in TS but there is
    /// no "click elsewhere keeps it open" case worth keeping; closing
    /// restores focus to the topmost remaining overlay (or the shell).
    fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.take().is_none() {
            return;
        }
        self.refocus_top(window);
        cx.notify();
    }

    /// Menu keyboard handling — Esc closes; Up/Down move the highlight
    /// across activatable rows (separators and disabled items are
    /// skipped, matching Base UI menu typeahead-free navigation);
    /// Enter/Space activates.
    fn handle_context_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.context_menu.as_mut() else {
            return;
        };
        // Indices of activatable rows, in order.
        let nav: Vec<usize> = menu
            .items
            .iter()
            .enumerate()
            .filter(|(_, i)| !i.separator && !i.disabled && i.action.is_some())
            .map(|(idx, _)| idx)
            .collect();
        if nav.is_empty() {
            return;
        }
        // Current highlight position inside `nav` (the stored index is
        // an item index; fall back to the first activatable row).
        let pos = nav.iter().position(|i| *i == menu.index).unwrap_or(0);
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_context_menu(window, cx);
                return;
            }
            "up" => {
                let next = if pos == 0 { nav.len() - 1 } else { pos - 1 };
                self.context_menu.as_mut().unwrap().index = nav[next];
            }
            "down" => {
                let next = (pos + 1) % nav.len();
                self.context_menu.as_mut().unwrap().index = nav[next];
            }
            "enter" | "space" => {
                let idx = nav[pos];
                if let Some(action) = self
                    .context_menu
                    .as_ref()
                    .and_then(|m| m.items.get(idx))
                    .and_then(|i| i.action.clone())
                {
                    self.run_context_action(action, window, cx);
                    return;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Activate one menu row — closes the menu, then runs the same
    /// dispatch the palette `run` closures / row `on_click`s perform.
    /// Mutating RPCs ride `bridge_rpc_mut`/`machine_frame`; fixture
    /// mounts record them in `rpc_requests`/`client_frames`.
    fn run_context_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu = None;
        match action {
            ContextMenuAction::MachineConnect { machine } => self.machine_frame(
                serde_json::json!({ "type": "machine_connect", "machine": machine }),
            ),
            ContextMenuAction::MachineDisconnect { machine } => self.machine_frame(
                serde_json::json!({ "type": "machine_disconnect", "machine": machine }),
            ),
            ContextMenuAction::NewWorkspace { machine } => {
                // `newWorkspace(machine)`: `workspace.create {focus:true}`
                // then back to the default route — the herdr-focused
                // workspace shows again.
                self.bridge_rpc_mut(
                    &machine,
                    "workspace.create",
                    serde_json::json!({ "focus": true }),
                );
                self.selected_workspace = None;
                self.arm_refocus(true);
            }
            ContextMenuAction::FocusWorkspace {
                machine,
                workspace_id,
            } => {
                self.select_workspace(machine, workspace_id, cx);
                // `requestFocusHandoff` — defer terminal focus like the
                // go-to jump does (issue #657 mechanics).
                self.arm_refocus(true);
            }
            ContextMenuAction::RenameWorkspace {
                machine,
                workspace_id,
                label,
            } => self.open_rename(
                RenameKind::Workspace,
                workspace_id,
                label,
                machine,
                window,
                cx,
            ),
            ContextMenuAction::CopyWorkspaceId { workspace_id } => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(workspace_id));
            }
            ContextMenuAction::CloseWorkspace {
                machine,
                workspace_id,
                title,
                pane_count,
            } => self.request_workspace_close(
                machine, workspace_id, title, pane_count, window, cx,
            ),
            ContextMenuAction::FocusTab { machine, tab_id } => {
                self.bridge_rpc_mut(
                    &machine,
                    "tab.focus",
                    serde_json::json!({ "tab_id": tab_id }),
                );
                // `requestFocusHandoff` — the focused pane's terminal
                // takes window focus once the pushed snapshot lands.
                self.arm_refocus(true);
            }
            ContextMenuAction::RenameTab {
                machine,
                tab_id,
                label,
            } => self.open_rename(RenameKind::Tab, tab_id, label, machine, window, cx),
            ContextMenuAction::TabMove {
                machine,
                tab_id,
                insert_index,
            } => {
                self.bridge_rpc_mut(
                    &machine,
                    "tab.move",
                    serde_json::json!({ "tab_id": tab_id, "insert_index": insert_index }),
                );
            }
            ContextMenuAction::CloseTab { machine, tab_id } => {
                // Same dispatch as the tab-strip × (`close_tab`,
                // issue #745) — `tab.close` and let the snapshot move
                // focus; no deferred refocus arm.
                self.close_tab(machine, tab_id, cx);
            }
        }
        self.rebuild_model();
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
            || self.context_menu.is_some()
        {
            return;
        }
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        // Escape dismisses the hover card first — it is the only
        // non-modal transient surface (issue #754).
        if ks.key == "escape" && self.hover_card.is_some() {
            self.hover_card = None;
            cx.notify();
            return;
        }
        if shortcuts::palette_chord(&ks.key, &mods) {
            self.toggle_palette(window, cx);
            return;
        }
        // T3 `rightPanel.toggle` (`mod+alt+b`, issue #636) — flips the
        // docked right panel's visibility like T3's `isOpen` toggle;
        // the GPUI host's right panel is the Plugins panel.
        if shortcuts::matches(&shortcuts::SHORTCUT_RIGHT_PANEL, &ks.key, &mods) {
            self.toggle_plugins(cx);
            return;
        }
        // TS registers ⌘B unconditionally but `metaKey` only exists on
        // macOS in practice; the palette hint is macOS-gated the same
        // way (`isMacPlatform()`).
        if shortcuts::is_mac() && shortcuts::matches(&shortcuts::SHORTCUT_SIDEBAR, &ks.key, &mods) {
            self.sidebar_open = !self.sidebar_open;
            self.persist_save();
            cx.notify();
            return;
        }
        // Pane find (issue #750): Cmd+F / Ctrl+Shift+F — the TS
        // `PaneTerminal.tsx` `onFindKey` chord. It only fires while a
        // mounted pane terminal (or the open bar) holds focus — the
        // terminal view swallows the keystroke so it never reaches
        // the pty, and this handler opens/retargets the bar.
        if shortcuts::find_chord(&ks.key, &mods) {
            self.open_find_for_focused_terminal(window, cx);
        }
    }

    /* ------------------------- pane find bar (#750) ---------------------- */

    /// The find chord landed on the shell: open the bar for the
    /// mounted terminal that currently holds window focus — the TS
    /// listener lives on the pane host, so the chord only applies to
    /// the focused pane. The open bar re-asserts itself (TS
    /// `setSearchOpen(true)` is a no-op while open); any other
    /// focused element (sidebar rows, chrome) ignores the chord.
    fn open_find_for_focused_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(focused) = window.focused(cx) else {
            return;
        };
        if focused == self.find_focus {
            cx.notify();
            return;
        }
        let target = self
            .terminals
            .iter()
            .find(|(_, t)| t.view.read(cx).focus_handle() == focused)
            .map(|(key, _)| key.clone());
        if let Some(key) = target {
            self.open_find(&key, window, cx);
        }
    }

    /// Open (or retarget) the find bar on `key`'s terminal: stale
    /// highlights on the previously-searched surface are cleared
    /// first — the TS `closeSearch` runs `search("")` on unmount, and
    /// a retarget must not leave the old pane washed.
    fn open_find(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.find.as_ref().map(|f| f.pane.clone()) {
            if prev != key {
                if let Some(t) = self.terminals.get(&prev) {
                    let _ = t.surface.borrow_mut().search("");
                }
            }
        }
        if let Some(t) = self.terminals.get(key) {
            let _ = t.surface.borrow_mut().search("");
        }
        self.find = Some(FindBar {
            pane: key.to_string(),
            query: String::new(),
            matches: 0,
        });
        let fh = self.find_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    /// Esc / × — clears the engine highlights (`search("")`, the TS
    /// `closeSearch`) and returns focus to the pane's terminal so
    /// typing resumes in the pty.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = self.find.take() else {
            return;
        };
        if let Some(t) = self.terminals.get(&find.pane) {
            let _ = t.surface.borrow_mut().search("");
            let fh = t.view.read(cx).focus_handle();
            window.focus(&fh);
        } else {
            self.refocus_top(window);
        }
        cx.notify();
    }

    /// Find-bar keys — the `PaneTerminal.tsx` input `onKeyDown` plus
    /// the query edit: Enter steps newer (Shift+Enter older), Esc
    /// closes, ↑/↓ step like the bar's buttons (the field has no
    /// caret — the palette/dialog append-only convention), printable
    /// text re-runs the engine search on every edit.
    fn handle_find_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = Mods::from_gpui(&ks.modifiers);
        // The chord re-asserts the open bar (TS `setSearchOpen(true)`).
        if shortcuts::find_chord(&ks.key, &mods) {
            cx.notify();
            return;
        }
        match ks.key.as_str() {
            "escape" => self.close_find(window, cx),
            "enter" => {
                let toward = if ks.modifiers.shift { "older" } else { "newer" };
                self.find_step(toward, cx);
            }
            "up" => self.find_step("older", cx),
            "down" => self.find_step("newer", cx),
            "backspace" => {
                if let Some(f) = &mut self.find {
                    f.query.pop();
                }
                self.find_apply_query(cx);
            }
            _ => {
                if let Some(c) = &ks.key_char {
                    // Modified keystrokes are chords, not text — same
                    // guard the palette/dialog inputs apply.
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        if let Some(f) = &mut self.find {
                            f.query.push_str(c);
                        }
                        self.find_apply_query(cx);
                        return;
                    }
                }
                cx.notify();
            }
        }
    }

    /// Re-run the engine search for the bar's current query and store
    /// the match count — `SurfaceCore::search` reports every match in
    /// screen + scrollback history, the same set the TS
    /// `surface.search(needle).length` counted.
    fn find_apply_query(&mut self, cx: &mut Context<Self>) {
        let Some(find) = self.find.clone() else {
            return;
        };
        let count = self
            .terminals
            .get(&find.pane)
            .and_then(|t| t.surface.borrow_mut().search(&find.query).ok())
            .unwrap_or(0);
        if let Some(f) = &mut self.find {
            f.matches = count;
        }
        cx.notify();
    }

    /// Step the engine's match selection — `search_step` moves the
    /// surface selection onto the next/previous match (the highlight
    /// wash + selection paint are the core's `RenderSet*` effects).
    fn find_step(&mut self, toward: &str, cx: &mut Context<Self>) {
        let Some(find) = self.find.clone() else {
            return;
        };
        if let Some(t) = self.terminals.get(&find.pane) {
            let _ = t.surface.borrow_mut().search_step(toward);
        }
        cx.notify();
    }

    /// The find bar overlay — `PaneTerminal.tsx` search chrome:
    /// top-right over the terminal region, ui-kit `Input` visual +
    /// match count + ghost prev/next/close buttons. The bar's
    /// `track_focus`/`on_key_down` routes typing to
    /// [`AppView::handle_find_key`]; `.occlude()` keeps clicks off the
    /// terminal's pointer reporting underneath.
    fn render_find_bar(
        &self,
        p: &Palette,
        pane_key: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (query, matches) = self
            .find
            .as_ref()
            .filter(|f| f.pane == pane_key)
            .map(|f| (f.query.clone(), f.matches))
            .unwrap_or_default();
        div()
            .id(SharedString::from(format!("find.bar.{pane_key}")))
            .debug_selector(|| "find.bar".to_string())
            .absolute()
            .top(px(8.0))
            .right(px(8.0))
            .occlude()
            .flex()
            .items_center()
            .gap(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .p(px(4.0))
            .track_focus(&self.find_focus)
            .on_key_down(cx.listener(|view, event, window, cx| {
                view.handle_find_key(event, window, cx);
            }))
            // Query field — ui-kit Input is the visual contract; the
            // text itself is edited by `handle_find_key` (the
            // palette/dialog convention).
            .child(
                div()
                    .w(px(160.0))
                    .child(
                        Input::new(SharedString::from(format!("find.input.{pane_key}")))
                            .value(query)
                            .placeholder("Search")
                            .focused(true)
                            .render(p)
                            .debug_selector(|| "find.input".to_string()),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "find.count".to_string())
                    .w(px(32.0))
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .text_center()
                    .child(matches.to_string()),
            )
            .child(
                Button::new(
                    SharedString::from(format!("find.older.{pane_key}")),
                    "↑",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!("find.older.{pane_key}")))
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.find_step("older", cx);
                }))
                .render(p, false, false)
                .debug_selector(|| "find.older".to_string()),
            )
            .child(
                Button::new(
                    SharedString::from(format!("find.newer.{pane_key}")),
                    "↓",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!("find.newer.{pane_key}")))
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.find_step("newer", cx);
                }))
                .render(p, false, false)
                .debug_selector(|| "find.newer".to_string()),
            )
            .child(
                Button::new(
                    SharedString::from(format!("find.close.{pane_key}")),
                    "×",
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!("find.close.{pane_key}")))
                .on_click(cx.listener(|view, _ev, window, cx| {
                    view.close_find(window, cx);
                }))
                .render(p, false, false)
                .debug_selector(|| "find.close".to_string()),
            )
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
        self.open_settings_section(SettingsSection::General, window, cx);
    }

    /// `open_settings` landing on a specific section — the canvas
    /// disabled-state "Open Connections" action (issue #421) and the
    /// settings-search `openSetting` path share this.
    fn open_settings_section(
        &mut self,
        section: SettingsSection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_open = true;
        self.settings_section = section;
        self.settings_editing = None;
        // Fresh search state per open — the TS modal remounts and
        // `useState("")` resets the query (issue #753).
        self.settings_query.clear();
        self.settings_search_active = false;
        let fh = self.settings_focus.clone();
        window.focus(&fh);
        cx.notify();
    }

    /// `openSetting` — a `SETTING_SEARCH` result click switches the
    /// section (the `navigate(settingsHash(r.section))` half); the
    /// GPUI content scroller has no scroll-to-anchor, so landing on
    /// the section top is the honest equivalent (issue #753).
    fn open_settings_result(&mut self, entry: SettingSearchEntry, cx: &mut Context<Self>) {
        self.settings_section = entry.section;
        self.settings_editing = None;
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
        let fh = if self.context_menu.is_some() {
            self.context_menu_focus.clone()
        } else if self.dialog.is_some() {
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
            self.persist_save();
        }
        self.settings_editing = None;
        cx.notify();
    }

    /// B7 — write the persisted UI state (`settings-persistence@1`).
    /// Storage-unavailable (`persist_path: None`) is a silent no-op,
    /// the TS private-mode posture.
    fn persist_save(&self) {
        if let Some(path) = &self.persist_path {
            let state = persist::UiState {
                appearance: self.appearance,
                settings: self.settings.clone(),
                sidebar_open: self.sidebar_open,
                plugins_panel_open: self.plugin_panel_open,
                // `setLocalStorageNumber` parity: the key stays absent
                // until a non-default width exists — absent reads back
                // as the default, same as the TS store.
                sidebar_width: (self.sidebar_width != SIDEBAR_DEFAULT_WIDTH)
                    .then_some(self.sidebar_width),
                // Every section is written explicitly — the TS store
                // only writes on toggle, but an explicit value reads
                // back identically and keeps the file self-describing.
                agent_shelves: self
                    .agent_shelf_expanded
                    .iter()
                    .map(|(s, e)| (s.as_str().to_string(), *e))
                    .collect(),
            };
            let _ = persist::save(path, &state);
        }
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
        self.bridge_rpc_mut(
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
        self.open_dialog(
            DialogState::Rename {
                machine,
                target: RenameTarget {
                    kind,
                    id,
                    label: label.clone(),
                },
                value: label,
            },
            window,
        );
        cx.notify();
    }

    /// Drop the open dialog's in-flight requests and release any
    /// surface-owned async slots — in-flight dialog requests die with
    /// the dialog (the TS `cancelled` flag in each effect's cleanup),
    /// and the conversations store's refresh inflight slot must be
    /// freed or the machine could never refresh again.
    fn drop_dialog_state(&mut self) {
        if let Some(DialogState::Conversations(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.conversations.end_refresh(&machine);
        }
        if let Some(DialogState::Usage(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.usage.end_refresh(&machine);
        }
        if let Some(DialogState::Handoffs(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.handoffs.end_refresh(&machine);
            self.handoffs.end_capability_probe(&machine);
        }
        self.dialog_pending.clear();
    }

    fn cancel_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_dialog_state();
        self.dialog = None;
        self.dialog_field = 0;
        self.refocus_top(window);
        cx.notify();
    }

    /// Confirm/submit the open dialog — Enter key, ⌘/Ctrl+Enter where
    /// the TS binds it, and the footer buttons share this path.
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
                self.dialog = None;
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
                self.dialog = None;
            }
            DialogState::Machine(d) => self.submit_machine_dialog(d, window, cx),
            DialogState::PaneMessage(d) => self.submit_pane_message(d, window, cx),
            DialogState::Git(d) => self.submit_git_dialog(d, window, cx),
            // Enter in the search field submits like the TS form.
            DialogState::Conversations(_) => self.conversations_search_submit(cx),
            // Enter re-runs the usage refresh — the surface has no
            // submit action; filters debounce on their own.
            DialogState::Usage(_) => self.usage_refresh(cx),
            // An open mutation form submits like its confirm button;
            // otherwise Enter re-runs the handoffs refresh.
            DialogState::Handoffs(_) => {
                let mutation_open = matches!(
                    &self.dialog,
                    Some(DialogState::Handoffs(d)) if d.mutation.is_some()
                );
                if mutation_open {
                    self.handoffs_mutation_submit(cx);
                } else {
                    self.handoffs_refresh(cx);
                }
            }
            // Read-only/browse dialogs: Enter closes like Esc.
            DialogState::PaneDetails(_) | DialogState::PaneCopy(_) => {
                self.cancel_dialog(window, cx);
                return;
            }
            DialogState::Worktrees(_) => {
                self.cancel_dialog(window, cx);
                return;
            }
        }
        self.refocus_top(window);
        cx.notify();
    }

    /* ------------------- dialog suite I/O (issue #667) ------------------ */

    /// Machine owning the content area — pane-scoped dialogs always
    /// target it (the TS dialogs receive `machine` from the route).
    fn content_machine(&self) -> String {
        self.model
            .content
            .as_ref()
            .map(|c| c.machine.clone())
            .unwrap_or_else(|| self.selected_machine.clone())
    }

    /// `dlg-N` correlation ids — unique per view, stable enough for
    /// `rpc_result` routing (the `ui-` prefix of `bridge.rpc` is for
    /// uncorrelated calls).
    fn next_dialog_id(&mut self) -> String {
        self.dialog_seq += 1;
        format!("dlg-{}", self.dialog_seq)
    }

    /// Correlated `rpc` for the open dialog — the counterpart of the
    /// worktree index's `rpc_with_id`. Fixture mounts have no bridge;
    /// the pending entry is still registered and simply never resolves.
    fn dialog_rpc(
        &mut self,
        machine: &str,
        method: &str,
        params: serde_json::Value,
        request: DialogRequest,
    ) {
        let id = self.next_dialog_id();
        if let DataSource::Live(bridge) = &self.data {
            let _ = bridge.rpc_with_id(machine, method, params, &id);
        }
        self.dialog_pending.insert(id, request);
    }

    /// `plugin_call` frame (ADR-0011) for the open dialog — git and
    /// conversations commands share the same correlated `rpc_result`.
    fn dialog_plugin_call(
        &mut self,
        machine: &str,
        plugin: &str,
        command: &str,
        args: Vec<String>,
        timeout_ms: Option<u64>,
        request: DialogRequest,
    ) {
        let id = self.next_dialog_id();
        match &mut self.data {
            DataSource::Live(bridge) => {
                // Dialog plugin calls never carry a stdin payload — the
                // parameter exists so the full `plugin_call` form set is
                // reachable (issue #687); `None` keeps the field off the
                // wire entirely.
                let _ = bridge.plugin_call(machine, plugin, command, args, None, timeout_ms, &id);
            }
            // Fixture mounts record the same frame shape
            // `BridgeHost::plugin_call` emits so tests can assert the
            // argv/timeout and answer via `inject_dialog_result`.
            DataSource::Fixture(f) => {
                let mut frame = serde_json::Map::new();
                frame.insert("type".into(), serde_json::json!("plugin_call"));
                frame.insert("id".into(), serde_json::json!(id));
                frame.insert("machine".into(), serde_json::json!(machine));
                frame.insert("plugin".into(), serde_json::json!(plugin));
                frame.insert("command".into(), serde_json::json!(command));
                if !args.is_empty() {
                    frame.insert(
                        "args".into(),
                        serde_json::Value::Array(
                            args.into_iter().map(serde_json::Value::String).collect(),
                        ),
                    );
                }
                if let Some(ms) = timeout_ms {
                    frame.insert("timeout_ms".into(), serde_json::json!(ms));
                }
                f.plugin_requests.push(serde_json::Value::Object(frame));
            }
        }
        self.dialog_pending.insert(id, request);
    }

    /// Correlated non-RPC client frame for the open dialog — the
    /// conversations refresh's `plugin_list` discovery step (a client
    /// frame like `plugin_call`, not an `rpc` method). Fixture mounts
    /// record the same shape `BridgeHost::send_client_frame` emits.
    fn dialog_client_frame(
        &mut self,
        machine: &str,
        frame_type: &str,
        extra: serde_json::Value,
        request: DialogRequest,
    ) {
        let id = self.next_dialog_id();
        let mut frame = serde_json::Map::new();
        frame.insert("type".into(), serde_json::json!(frame_type));
        frame.insert("id".into(), serde_json::json!(id));
        frame.insert("machine".into(), serde_json::json!(machine));
        if let serde_json::Value::Object(map) = extra {
            for (k, v) in map {
                frame.insert(k, v);
            }
        }
        let frame = serde_json::Value::Object(frame);
        match &mut self.data {
            DataSource::Live(bridge) => {
                let _ = bridge.send_client_frame(frame);
            }
            DataSource::Fixture(f) => f.plugin_requests.push(frame),
        }
        self.dialog_pending.insert(id, request);
    }

    /// Test hook — resolve one pending dialog request the way
    /// `poll_bridge`'s `rpc_result` drain does (fixture mounts have no
    /// bridge). `error` mirrors the `rpc_result` `error` payload.
    #[doc(hidden)]
    pub fn inject_dialog_result(
        &mut self,
        id: &str,
        ok: bool,
        result: Option<serde_json::Value>,
        error: Option<serde_json::Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.dialog_pending.remove(id) else {
            return;
        };
        let frame = crate::bridge_host::RpcResultFrame {
            id: id.to_string(),
            machine: String::new(),
            ok,
            result,
            error,
        };
        self.handle_dialog_result(request, frame);
        cx.notify();
    }

    /// Replace the open dialog — drops any pending requests of the
    /// previous one (the TS `cancelled` cleanup) and claims focus.
    fn open_dialog(&mut self, dialog: DialogState, window: &mut Window) {
        self.drop_dialog_state();
        self.dialog = Some(dialog);
        self.dialog_field = 0;
        let fh = self.dialog_focus.clone();
        window.focus(&fh);
    }

    /* ------------------------- machine dialog ------------------------- */

    /// `setMachineDialog({mode, machine})` — settings Connections rows
    /// pass `Some(machine)` for rename/remove; add passes `None`.
    pub fn open_machine_dialog(
        &mut self,
        mode: MachineDialogMode,
        machine: Option<&crate::model::MachineModel>,
        window: &mut Window,
    ) {
        let (machine_id, machine_label, machine_target) = machine
            .map(|m| {
                (
                    m.id.clone(),
                    m.label.clone(),
                    m.target.clone().or_else(|| {
                        if m.id == "local" {
                            None
                        } else {
                            Some(m.id.clone())
                        }
                    }),
                )
            })
            .unwrap_or_default();
        let (label, target, session) = match mode {
            MachineDialogMode::Rename => (machine_label.clone(), String::new(), String::new()),
            MachineDialogMode::Add => (String::new(), String::new(), String::new()),
            MachineDialogMode::Remove => (String::new(), String::new(), String::new()),
        };
        self.open_dialog(
            DialogState::Machine(dialogs::MachineDialog {
                mode,
                machine_id,
                machine_label,
                machine_target,
                label,
                target,
                session,
                busy: false,
                error: None,
                request_id: None,
            }),
            window,
        );
    }

    /// `submit()` in MachineDialog.tsx — validation/close/frame plan
    /// comes from [`dialogs::machine_submit`]; the frame goes out as a
    /// `machine_*` client frame correlated through `rpc_result`.
    fn submit_machine_dialog(
        &mut self,
        d: dialogs::MachineDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match dialogs::machine_submit(&d, &self.next_dialog_id()) {
            MachineAction::Reject(message) => {
                if let Some(DialogState::Machine(cur)) = &mut self.dialog {
                    cur.error = Some(message.to_string());
                }
            }
            MachineAction::Close => {
                self.dialog = None;
            }
            MachineAction::Send(frame) => {
                // The frame carries its own `id` — register the same id
                // for result routing.
                let id = frame
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !id.is_empty() {
                    self.dialog_pending.insert(id.clone(), DialogRequest::MachineFrame);
                }
                if let DataSource::Live(bridge) = &self.data {
                    let _ = bridge.send_client_frame(frame);
                }
                if let Some(DialogState::Machine(cur)) = &mut self.dialog {
                    cur.busy = true;
                    cur.error = None;
                    cur.request_id = Some(id);
                }
                // Stay open while busy — Esc is blocked via
                // `DialogState::close_blocked`.
                return;
            }
        }
        self.refocus_top(window);
        cx.notify();
    }

    /* ------------------------ pane details ---------------------------- */

    /// `setDetailsPane(pane)` — fires the three independent diagnostics
    /// reads (`usePaneDiagnostics`): `pane.process_info` always,
    /// `agent.explain` + `agent.read` only for agent panes. Each fails
    /// on its own so older herdr versions degrade field by field.
    pub fn open_pane_details(&mut self, pane: &CanvasPane, window: &mut Window) {
        let info = &pane.info;
        let pane_id = pane.pane_id.clone();
        let machine = self.content_machine();
        let is_agent = info
            .agent
            .as_deref()
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        let dialog = DialogState::PaneDetails(dialogs::PaneDetailsDialog {
            machine: machine.clone(),
            pane_id: pane_id.clone(),
            is_agent,
            info: info.clone(),
            process_info: None,
            process_error: None,
            explain: None,
            recent_output: None,
            output_truncated: false,
        });
        self.open_dialog(dialog, window);
        self.dialog_rpc(
            &machine,
            "pane.process_info",
            serde_json::json!({ "pane_id": pane_id }),
            DialogRequest::DetailsProcess,
        );
        if is_agent {
            self.dialog_rpc(
                &machine,
                "agent.explain",
                serde_json::json!({ "target": pane_id }),
                DialogRequest::DetailsExplain,
            );
            self.dialog_rpc(
                &machine,
                "agent.read",
                serde_json::json!({
                    "target": pane_id,
                    "lines": report_copy::DETAILS_READ_LINES,
                    "format": "text",
                    "strip_ansi": true,
                }),
                DialogRequest::DetailsRead,
            );
        }
    }

    /* ------------------------- pane message --------------------------- */

    /// `setMessagePane(pane)` — TS only offers this for agent panes via
    /// the context card; the palette row applies the same gate.
    pub fn open_pane_message(&mut self, pane: &CanvasPane, window: &mut Window) {
        let info = &pane.info;
        let agent = info.agent.clone().filter(|a| !a.is_empty());
        let is_agent = agent.is_some();
        let machine = self.content_machine();
        self.open_dialog(
            DialogState::PaneMessage(dialogs::PaneMessageDialog {
                machine,
                pane_id: pane.pane_id.clone(),
                is_agent,
                agent,
                text: String::new(),
                sending: false,
                error: None,
                pending_stage: None,
            }),
            window,
        );
    }

    /// `submit()` in PaneMessageDialog.tsx — trimmed-empty is a no-op;
    /// agent panes get one `agent.prompt`, plain shells the
    /// `pane.send_text` → `pane.send_keys enter` pair (stage 2 fires
    /// only after stage 1 succeeds, like the TS `await` chain).
    fn submit_pane_message(
        &mut self,
        d: dialogs::PaneMessageDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(plan) =
            dialogs::pane_message_plan(&d.pane_id, d.is_agent, &d.text)
        else {
            // Empty trim — the TS submit returns silently, dialog stays.
            return;
        };
        if let Some(DialogState::PaneMessage(cur)) = &mut self.dialog {
            cur.sending = true;
            cur.error = None;
        }
        // Stage 1 (or the only agent call).
        let (method, params) = plan[0].clone();
        self.dialog_rpc(
            &d.machine,
            &method,
            params,
            DialogRequest::MessageSendText,
        );
        if let Some(DialogState::PaneMessage(cur)) = &mut self.dialog {
            cur.pending_stage = Some(dialogs::MessageStage::SendText);
        }
        self.refocus_top(window);
        cx.notify();
    }

    /* --------------------------- pane copy ---------------------------- */

    /// `setCopyPane(pane)` — the bounded load starts immediately:
    /// transcript paging (`conversations history --pane`), scrollback
    /// captured once from the mounted terminal, `agent.read` deferred
    /// until the transcript+scrollback verdict is known (TS effect).
    pub fn open_pane_copy(&mut self, pane: &CanvasPane, window: &mut Window) {
        let info = &pane.info;
        let is_agent = info
            .agent
            .as_deref()
            .map(|a| !a.is_empty())
            .unwrap_or(false);
        let machine = self.content_machine();
        let pane_id = pane.pane_id.clone();
        let scrollback = self.pane_scrollback_input(&machine, &pane_id);
        let mut notes = Vec::new();
        if let Some(note) = scrollback.unavailable_note.clone() {
            notes.push(note);
        }
        let dialog = DialogState::PaneCopy(PaneCopyDialog {
            machine: machine.clone(),
            pane_id: pane_id.clone(),
            is_agent,
            candidates: Vec::new(),
            scrollback,
            notes,
            pending: true,
            transcript: Some(dialogs::TranscriptLoad {
                events: Vec::new(),
                session: None,
                cursor: None,
                pages: 0,
                finished: false,
            }),
            selected_id: None,
            clean: true,
            copy_state: dialogs::CopyState::Idle,
            start_pattern: self.settings.terminal.copy_start_pattern.clone(),
            end_pattern: self.settings.terminal.copy_end_pattern.clone(),
        });
        self.open_dialog(dialog, window);
        self.issue_copy_transcript_page(&machine, &pane_id, None);
    }

    /// One `conversations history` page — `cursor: None` starts the
    /// bounded read (`TRANSCRIPT_PAGE_LIMIT` × `TRANSCRIPT_MAX_PAGES`).
    fn issue_copy_transcript_page(&mut self, machine: &str, pane_id: &str, cursor: Option<String>) {
        let args = report_copy::history_args(
            pane_id,
            report_copy::TRANSCRIPT_PAGE_LIMIT,
            cursor.as_deref(),
        );
        self.dialog_plugin_call(
            machine,
            report_copy::CONVERSATIONS_PLUGIN_ID,
            "history",
            args,
            None,
            DialogRequest::CopyTranscriptPage,
        );
    }

    /// `text_of` over the mounted terminal's kept history — the
    /// `readScrollback` port. `None` fields + a note when the surface
    /// is unmounted or the read fails (never fabricated text).
    fn pane_scrollback_input(&self, machine: &str, pane_id: &str) -> ScrollbackInput {
        let key = terminal_key(machine, pane_id);
        let Some(t) = self.terminals.get(&key) else {
            return ScrollbackInput {
                all: None,
                viewport: None,
                unavailable_note: Some("terminal surface not mounted".to_string()),
            };
        };
        let mut surface = t.surface.borrow_mut();
        let metrics = surface.metrics();
        let cols = metrics.map(|m| m.cols).unwrap_or(0).max(1);
        let rows = metrics.map(|m| m.rows).unwrap_or(0).max(1);
        surface.with_session(|s| {
            match s.history() {
                Ok(h) if h.total > 0 => {
                    let end_x = cols.saturating_sub(1).min(u16::MAX as u32) as u16;
                    let all = s.text_of(terminal_core::ScreenRange {
                        start: terminal_core::ScreenPoint { x: 0, y: 0 },
                        end: terminal_core::ScreenPoint {
                            x: end_x,
                            y: (h.total - 1) as u32,
                        },
                    });
                    let vp_end = (h.viewport_top + rows as u64 - 1).min(h.total - 1);
                    let viewport = if vp_end >= h.viewport_top {
                        s.text_of(terminal_core::ScreenRange {
                            start: terminal_core::ScreenPoint {
                                x: 0,
                                y: h.viewport_top as u32,
                            },
                            end: terminal_core::ScreenPoint { x: end_x, y: vp_end as u32 },
                        })
                        .ok()
                    } else {
                        None
                    };
                    match all {
                        Ok(all) => ScrollbackInput {
                            all: Some(all),
                            viewport,
                            unavailable_note: None,
                        },
                        Err(e) => ScrollbackInput {
                            all: None,
                            viewport: None,
                            unavailable_note: Some(format!("scrollback read failed: {e}")),
                        },
                    }
                }
                _ => ScrollbackInput {
                    all: None,
                    viewport: None,
                    unavailable_note: None,
                },
            }
        })
    }

    /// `copy()` in PaneCopyDialog.tsx — write the preview bytes
    /// (`displayText`, already noise-stripped when clean) to the
    /// clipboard; failures surface as an error state, never a fake
    /// "copied".
    fn copy_dialog_candidate(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(DialogState::PaneCopy(d)) = &self.dialog else {
            return;
        };
        let (candidates, _) = d.all_candidates();
        let Some(candidate) = d.selected(&candidates).cloned() else {
            return;
        };
        let text = d.display_text(&candidate);
        let item = gpui::ClipboardItem::new_string(text);
        cx.write_to_clipboard(item);
        if let Some(DialogState::PaneCopy(cur)) = &mut self.dialog {
            cur.copy_state = dialogs::CopyState::Copied;
        }
        cx.notify();
    }

    /* ---------------------------- worktrees --------------------------- */

    /// `setWorktreesOpen(true)` — the #333 docked surface rendered as a
    /// modal (the right panel currently hosts plugin surfaces only).
    /// `listParams` resolves exactly like the TS `useMemo`: `workspace_id` for
    /// worktree-backed workspaces, else the workspace cwd, else the
    /// "not a git repository" empty state (no RPC issued).
    pub fn open_worktrees_dialog(&mut self, window: &mut Window) {
        let content_machine = self.content_machine();
        let ws_id = self
            .model
            .content
            .as_ref()
            .and_then(|c| c.workspace_id.clone());
        let snapshot = self.snapshot_for(&content_machine);
        let ws = ws_id.as_deref().and_then(|id| {
            snapshot.and_then(|s| {
                s.workspaces
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .find(|w| w.workspace_id.as_deref() == Some(id))
                    .cloned()
            })
        });
        // `listParams` — `{"workspace_id"}` for worktree-backed
        // workspaces, `{"cwd"}` for plain git workspaces, `None` for
        // the "not a git repository" empty state (TS `useMemo`).
        let (list_params, source_workspace_id, repo_name) = if let Some(ws) = &ws {
            let ws_id_str = ws.workspace_id.clone().unwrap_or_default();
            if ws.worktree.is_some() {
                (
                    Some(serde_json::json!({ "workspace_id": ws_id_str })),
                    Some(ws_id_str),
                    ws.worktree.as_ref().and_then(|w| w.repo_name.clone()),
                )
            } else {
                match snapshot.and_then(|s| worktrees::workspace_cwd(s, ws)) {
                    Some(cwd) => (Some(serde_json::json!({ "cwd": cwd })), Some(ws_id_str), None),
                    None => (None, Some(ws_id_str), None),
                }
            }
        } else {
            (None, ws_id.clone(), None)
        };
        let machine = content_machine;
        let dialog = DialogState::Worktrees(dialogs::WorktreesDialog {
            machine: machine.clone(),
            workspace_id: ws_id.clone(),
            list_params: list_params.clone(),
            phase: if list_params.is_some() {
                dialogs::WorktreesPhase::Loading
            } else {
                dialogs::WorktreesPhase::Ready
            },
            entries: Vec::new(),
            source_workspace_id: source_workspace_id.clone().or_else(|| ws_id.clone()),
            repo_name,
            list_error: None,
            error: None,
            busy: None,
            confirm_remove: None,
            branch: String::new(),
            base: String::new(),
            label: String::new(),
            list_request_id: None,
        });
        self.open_dialog(dialog, window);
        if let Some(params) = list_params {
            self.issue_worktrees_list(&machine, params);
        }
    }

    fn issue_worktrees_list(&mut self, machine: &str, params: serde_json::Value) {
        self.dialog_rpc(
            machine,
            "worktree.list",
            params,
            DialogRequest::WorktreesList,
        );
    }

    /// `openEntry`/`createWorktree`/`removeEntry` share one busy gate —
    /// `busy` is the action key the TS disables rows on.
    fn worktrees_action(&mut self, busy: String, machine: String, method: &str, params: serde_json::Value, request: DialogRequest) {
        if let Some(DialogState::Worktrees(d)) = &mut self.dialog {
            d.busy = Some(busy);
            d.error = None;
        }
        self.dialog_rpc(&machine, method, params, request);
    }

    /* ------------------------------- git -------------------------------- */

    /// `panel-git` palette row / surface open — the full
    /// `GitSurface.tsx` section set as a modal (issue #685): status +
    /// capability probe immediately, files on capability resolve,
    /// each remaining section lazy-loads on first activation like the
    /// TS mount effects.
    pub fn open_git_dialog(&mut self, pane: &CanvasPane, window: &mut Window) {
        let machine = self.content_machine();
        let pane_id = pane.pane_id.clone();
        let dialog = DialogState::Git(dialogs::GitDialog {
            machine: machine.clone(),
            pane_id: pane_id.clone(),
            cap: GitCapState::Probing,
            status: GitStatusState::Loading,
            files: GitFilesState::Idle,
            selected_path: None,
            diff_staged: false,
            diff: GitDiffState::Idle,
            section: GitSection::Changes,
            message: String::new(),
            allow_empty: false,
            mutation: dialogs::GitMutationFeedback::default(),
            refresh_key: 0,
            history: dialogs::GitHistorySection::default(),
            compare: dialogs::GitCompareSection::default(),
            sync: GitSyncSection::default(),
            pr: dialogs::GitPrSection::default(),
        });
        self.open_dialog(dialog, window);
        self.dialog_plugin_call(
            &machine,
            git::GIT_PLUGIN_ID,
            "capability",
            Vec::new(),
            None,
            DialogRequest::GitCapability,
        );
        self.issue_git_status(&machine, &pane_id);
    }

    fn issue_git_status(&mut self, machine: &str, pane_id: &str) {
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "status",
            vec![pane_id.to_string()],
            None,
            DialogRequest::GitStatus,
        );
    }

    fn issue_git_files(&mut self, machine: &str, pane_id: &str) {
        let args = git::git_files_args(pane_id, &[]);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "files",
            args,
            None,
            DialogRequest::GitFiles,
        );
    }

    /// `load` in the diff section — `[pane] [--staged] [--path P]
    /// [--max-bytes DIFF_MAX_BYTES]` (patch format, the surface
    /// default).
    fn issue_git_diff(&mut self, machine: &str, pane_id: &str, staged: bool, path: Option<String>) {
        let paths: Vec<String> = path.clone().into_iter().collect();
        let args = git::git_diff_args(
            pane_id,
            staged,
            &paths,
            Some(git::DIFF_MAX_BYTES),
        );
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "diff",
            args,
            None,
            DialogRequest::GitDiff { staged, path },
        );
    }

    /* ------------------- #685: remaining git sections ----------------- */

    /// `fetchGitLog` — `[pane] [--limit N] [--skip N]`; `skip == 0`
    /// replaces the list, `skip > 0` appends (`Load more`).
    fn issue_git_log(&mut self, machine: &str, pane_id: &str, limit: u32, skip: usize) {
        let args = git::git_log_args(pane_id, limit, skip);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "log",
            args,
            None,
            DialogRequest::GitLog { skip },
        );
    }

    /// `fetchGitCompare` — positional base/head encoding lives in
    /// `git_compare_args`; `COMPARE_MAX_BYTES` bounds the patch.
    fn issue_git_compare(&mut self, machine: &str, pane_id: &str, base: &str, head: &str) {
        let args = git::git_compare_args(pane_id, base, head, Some(git::COMPARE_MAX_BYTES));
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "compare",
            args,
            None,
            DialogRequest::GitCompare,
        );
    }

    /// `gitRemote` — the sync section's remote list read.
    fn issue_git_remote(&mut self, machine: &str, pane_id: &str) {
        let args = git::git_remote_args(pane_id);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "remote",
            args,
            None,
            DialogRequest::GitRemote,
        );
    }

    /// `fetchGitPrStatus` — `pr status <pane> [--repo]`.
    fn issue_git_pr_status(&mut self, machine: &str, pane_id: &str, repo: &str) {
        let args = git::git_pr_status_args(pane_id, repo);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "pr",
            args,
            Some(git::GIT_REMOTE_TIMEOUT_MS),
            DialogRequest::GitPrStatus,
        );
    }

    /// `fetchGitPrList` — `pr list <pane> [--state] [--head] [--repo]`.
    fn issue_git_pr_list(
        &mut self,
        machine: &str,
        pane_id: &str,
        filter: dialogs::GitPrListFilter,
        head: &str,
        repo: &str,
    ) {
        let args = git::git_pr_list_args(pane_id, Some(filter.as_str()), None, head, repo);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "pr",
            args,
            Some(git::GIT_REMOTE_TIMEOUT_MS),
            DialogRequest::GitPrList,
        );
    }

    /// `fetchGitPrView` — `pr view <pane> <number> [--repo]`.
    fn issue_git_pr_view(&mut self, machine: &str, pane_id: &str, number: f64, repo: &str) {
        let args = git::git_pr_view_args(pane_id, number, repo);
        self.dialog_plugin_call(
            machine,
            git::GIT_PLUGIN_ID,
            "pr",
            args,
            Some(git::GIT_REMOTE_TIMEOUT_MS),
            DialogRequest::GitPrView { number },
        );
    }

    /// Section switcher — sets the active `SECTIONS` entry and fires
    /// the lazy first-load each TS section runs on mount (history
    /// page 1, compare's implicit upstream run, the remote list, the
    /// forge status+list pair). Capability gates mirror the TS
    /// `supported === true` checks.
    fn git_select_section(&mut self, section: GitSection, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        if d.section == section {
            return;
        }
        d.section = section;
        self.dialog_field = 0;
        self.git_lazy_load_active();
        cx.notify();
    }

    /// Lazy first-load for the *active* section — the TS mount effects
    /// (`supported === true` gates) shared by the section switcher and
    /// the capability-resolve path: a section opened while the probe
    /// is still in flight loads as soon as `cap` turns `Ready`.
    fn git_lazy_load_active(&mut self) {
        enum Plan {
            Log { limit: u32 },
            Compare,
            Remote,
            Pr { status: bool, list: bool },
        }
        let plan = {
            let Some(DialogState::Git(d)) = &self.dialog else {
                return;
            };
            match d.section {
                GitSection::History => {
                    if d.supports("log") == Some(true)
                        && !d.history.loaded
                        && !d.history.loading
                    {
                        Plan::Log {
                            limit: d.history.limit,
                        }
                    } else {
                        return;
                    }
                }
                GitSection::Compare => {
                    if d.supports("compare") == Some(true) && !d.compare.ran {
                        Plan::Compare
                    } else {
                        return;
                    }
                }
                GitSection::Sync => {
                    // `RemoteSyncBlock` lazy-loads once `canList` resolves.
                    if d.supports("remote") == Some(true) && !d.sync.remotes_loaded {
                        Plan::Remote
                    } else {
                        return;
                    }
                }
                GitSection::Prs => {
                    if d.supports("pr") != Some(true) {
                        return;
                    }
                    let status = !d.pr.status_loaded;
                    let list = !d.pr.list_loaded;
                    if !status && !list {
                        return;
                    }
                    Plan::Pr { status, list }
                }
                _ => return,
            }
        };
        let (machine, pane_id, pr_repo, pr_filter, pr_head, cmp_base, cmp_head) = {
            let Some(DialogState::Git(d)) = &self.dialog else {
                return;
            };
            (
                d.machine.clone(),
                d.pane_id.clone(),
                d.pr.repo.clone(),
                d.pr.list_filter,
                d.pr.head_filter.clone(),
                d.compare.base.clone(),
                d.compare.head.clone(),
            )
        };
        // Mark the in-flight flags under a mutable borrow.
        if let Some(DialogState::Git(d)) = &mut self.dialog {
            match plan {
                Plan::Log { .. } => {
                    d.history.loading = true;
                    d.history.error = None;
                }
                Plan::Compare => {
                    d.compare.ran = true;
                    d.compare.state = GitCompareState::Loading;
                }
                Plan::Remote => {
                    d.sync.remotes_loaded = true;
                    d.sync.remotes = GitRemoteState::Loading;
                }
                Plan::Pr { status, list } => {
                    if status {
                        d.pr.status_loaded = true;
                        d.pr.status = GitPrStatusState::Loading;
                    }
                    if list {
                        d.pr.list_loaded = true;
                        d.pr.list = GitPrListState::Loading;
                    }
                }
            }
        }
        match plan {
            Plan::Log { limit } => self.issue_git_log(&machine, &pane_id, limit, 0),
            Plan::Compare => self.issue_git_compare(&machine, &pane_id, &cmp_base, &cmp_head),
            Plan::Remote => self.issue_git_remote(&machine, &pane_id),
            Plan::Pr { status, list } => {
                if status {
                    self.issue_git_pr_status(&machine, &pane_id, &pr_repo);
                }
                if list {
                    self.issue_git_pr_list(&machine, &pane_id, pr_filter, &pr_head, &pr_repo);
                }
            }
        }
    }

    /// History `limit` select — one of `LOG_LIMITS`; changing it
    /// refetches page 1 like the TS `load` dep on `limit`.
    fn git_history_set_limit(&mut self, limit: u32, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        if d.section != GitSection::History || d.history.limit == limit {
            return;
        }
        d.history.limit = limit;
        d.history.commits.clear();
        d.history.has_more = false;
        d.history.loaded = false;
        d.history.loading = true;
        d.history.loading_more = false;
        d.history.error = None;
        let (machine, pane_id) = (d.machine.clone(), d.pane_id.clone());
        self.issue_git_log(&machine, &pane_id, limit, 0);
        cx.notify();
    }

    /// `Load more` — appends the next `limit`-sized page at
    /// `skip = commits.len()`.
    fn git_history_load_more(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        if !d.history.has_more || d.history.loading_more {
            return;
        }
        let (machine, pane_id, limit, skip) = (
            d.machine.clone(),
            d.pane_id.clone(),
            d.history.limit,
            d.history.commits.len(),
        );
        d.history.loading_more = true;
        d.history.error = None;
        self.issue_git_log(&machine, &pane_id, limit, skip);
        cx.notify();
    }

    /// `run` in CompareSection — issues `compare` with the current
    /// base/head fields and marks `ran` (the lazy first-run gate).
    fn git_compare_run(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let (machine, pane_id, base, head) = (
            d.machine.clone(),
            d.pane_id.clone(),
            d.compare.base.clone(),
            d.compare.head.clone(),
        );
        d.compare.ran = true;
        d.compare.state = GitCompareState::Loading;
        self.issue_git_compare(&machine, &pane_id, &base, &head);
        cx.notify();
    }

    /// Sync-section mutations — one `useGitMutation` per control;
    /// `slot` selects the feedback struct. Network-facing `fetch`/
    /// `push` carry the 120 s timeout like the TS `GIT_REMOTE_TIMEOUT_MS`.
    fn git_sync_mutation(&mut self, slot: GitSyncSlot, command: &str, args: Vec<String>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let feedback = match slot {
            GitSyncSlot::BranchCreate => &mut d.sync.create_mut,
            GitSyncSlot::BranchSwitch => &mut d.sync.switch_mut,
            GitSyncSlot::Upstream => &mut d.sync.upstream_mut,
            GitSyncSlot::Fetch => &mut d.sync.fetch_mut,
            GitSyncSlot::Push => &mut d.sync.push_mut,
            GitSyncSlot::PrCreate => &mut d.pr.create_mut,
        };
        if feedback.busy {
            return;
        }
        feedback.busy = true;
        feedback.error = None;
        feedback.notice = None;
        let (machine, pane_id) = (d.machine.clone(), d.pane_id.clone());
        let timeout = matches!(command, "fetch" | "push" | "pr")
            .then_some(git::GIT_REMOTE_TIMEOUT_MS);
        self.dialog_plugin_call(
            &machine,
            git::GIT_PLUGIN_ID,
            command,
            args,
            timeout,
            DialogRequest::GitSyncMutation {
                slot,
                command: command.to_string(),
            },
        );
        let _ = pane_id;
    }

    /// `gitBranchCreate`/`gitBranchSwitch` — `["branch", action, pane,
    /// name]` (+`--switch` for create-with-switch).
    fn git_branch_action(&mut self, action: &str, name: &str, switch_to: bool) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        let slot = if action == "create" {
            GitSyncSlot::BranchCreate
        } else {
            GitSyncSlot::BranchSwitch
        };
        let args = git::git_branch_args(action, &d.pane_id, name, switch_to);
        self.git_sync_mutation(slot, "branch", args);
    }

    /// `gitUpstream` — `["upstream", pane, ref]`.
    fn git_upstream_set(&mut self, upstream: &str) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        let args = git::git_upstream_args(&d.pane_id, upstream);
        self.git_sync_mutation(GitSyncSlot::Upstream, "upstream", args);
    }

    /// `gitFetch`/`gitPush` — remote argv builders; a push refspec
    /// without a remote is a `usage` error surfaced in the feedback,
    /// never sent (the TS `gitPushArgs` throw).
    fn git_remote_action(&mut self, push: bool) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        let pane_id = d.pane_id.clone();
        let result = if push {
            git::git_push_args(
                &pane_id,
                &d.sync.push_remote,
                &d.sync.refspec,
                d.sync.set_upstream,
                d.sync.force_with_lease,
            )
            .map(|args| (args, GitSyncSlot::Push, "push"))
        } else {
            Ok((
                git::git_fetch_args(&pane_id, &d.sync.fetch_remote, d.sync.prune),
                GitSyncSlot::Fetch,
                "fetch",
            ))
        };
        match result {
            Ok((args, slot, command)) => self.git_sync_mutation(slot, command, args),
            Err(message) => {
                if let Some(DialogState::Git(cur)) = &mut self.dialog {
                    cur.sync.push_mut.busy = false;
                    cur.sync.push_mut.error = Some(message);
                }
            }
        }
    }

    /// `gitPrCreate` — `pr create <pane> --title T …`; body is only
    /// sent when non-empty (the `--body-file` alternative is not
    /// exposed by the surface).
    fn git_pr_create(&mut self) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        if !d.can_create_pr() {
            return;
        }
        let (pane_id, title, body, draft, base, head, repo) = (
            d.pane_id.clone(),
            d.pr.create_title.trim().to_string(),
            d.pr.create_body.clone(),
            d.pr.create_draft,
            d.pr.create_base.clone(),
            d.pr.create_head.clone(),
            d.pr.repo.clone(),
        );
        let args = git::git_pr_create_args(&pane_id, &title, &body, draft, &base, &head, &repo);
        self.git_sync_mutation(GitSyncSlot::PrCreate, "pr", args);
    }

    /// PR row select — `setSelected` + `loadView`.
    fn git_pr_select(&mut self, number: f64, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        d.pr.selected = Some(number);
        d.pr.view = GitPrViewState::Loading;
        let (machine, pane_id, repo) = (d.machine.clone(), d.pane_id.clone(), d.pr.repo.clone());
        self.issue_git_pr_view(&machine, &pane_id, number, &repo);
        cx.notify();
    }

    /// Branch-status `View` button — selects + loads the branch's PR.
    fn git_pr_view_branch(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let number = match &d.pr.status {
            GitPrStatusState::Ready(r) => r.pr.as_ref().map(|p| p.number),
            _ => None,
        };
        let Some(number) = number else {
            return;
        };
        self.git_pr_select(number, cx);
    }

    /// `pr status` refresh button.
    fn git_pr_reload_status(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let (machine, pane_id, repo) = (d.machine.clone(), d.pane_id.clone(), d.pr.repo.clone());
        d.pr.status = GitPrStatusState::Loading;
        self.issue_git_pr_status(&machine, &pane_id, &repo);
        cx.notify();
    }

    /// `pr list` reload — applies the current state filter + head
    /// filter + repo override (the TS Enter/Reload path).
    fn git_pr_reload_list(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let (machine, pane_id, filter, head, repo) = (
            d.machine.clone(),
            d.pane_id.clone(),
            d.pr.list_filter,
            d.pr.head_filter.clone(),
            d.pr.repo.clone(),
        );
        d.pr.list = GitPrListState::Loading;
        self.issue_git_pr_list(&machine, &pane_id, filter, &head, &repo);
        cx.notify();
    }

    /// `remotes` reload button.
    fn git_remote_reload(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        let (machine, pane_id) = (d.machine.clone(), d.pane_id.clone());
        d.sync.remotes = GitRemoteState::Loading;
        self.issue_git_remote(&machine, &pane_id);
        cx.notify();
    }

    /// Stage/unstage/commit — `mutations.run` in GitSurface: busy gate,
    /// classified error or one-line notice, then status+files refetch.
    fn git_mutation(&mut self, command: &str, args: Vec<String>) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        if d.mutation.busy {
            return;
        }
        let machine = d.machine.clone();
        let pane_id = d.pane_id.clone();
        if let Some(DialogState::Git(cur)) = &mut self.dialog {
            cur.mutation.busy = true;
            cur.mutation.error = None;
            cur.mutation.notice = None;
        }
        self.dialog_plugin_call(
            &machine,
            git::GIT_PLUGIN_ID,
            command,
            args,
            None,
            DialogRequest::GitMutation {
                command: command.to_string(),
            },
        );
        let _ = pane_id;
    }

    /// Footer/Enter submit — routed by the active `GitSection`:
    /// Commit sends the message, Compare re-runs, the PRs head filter
    /// reloads the list (TS `onKeyDown Enter → loadList`), every other
    /// section submits through its own in-body buttons.
    fn submit_git_dialog(
        &mut self,
        d: dialogs::GitDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match d.section {
            GitSection::Commit => self.submit_git_commit(d, window, cx),
            GitSection::Compare => self.git_compare_run(cx),
            GitSection::Prs if self.dialog_field == 1 => self.git_pr_reload_list(cx),
            _ => {}
        }
    }

    /// `canSubmit` commit — `-m` per message line is built by
    /// `git_commit_args`; `--allow-empty` never substitutes.
    fn submit_git_commit(&mut self, d: dialogs::GitDialog, window: &mut Window, cx: &mut Context<Self>) {
        if !d.can_commit() {
            return;
        }
        let messages: Vec<String> = d
            .message
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        if messages.is_empty() {
            return;
        }
        let args = git::git_commit_args(&d.pane_id, &messages, d.allow_empty);
        self.git_mutation("commit", args);
        self.refocus_top(window);
        cx.notify();
    }

    /// Stage/unstage a file set — the row buttons and "Stage all"/
    /// "Unstage all" share this (`gitStage`/`gitUnstage` argv).
    fn git_stage_paths(&mut self, all: bool, paths: Vec<String>, unstaged: bool) {
        let Some(DialogState::Git(d)) = &self.dialog else {
            return;
        };
        let pane_id = d.pane_id.clone();
        // `gitStageArgs`/`gitUnstageArgs` share argv — only the plugin
        // command differs.
        let args = git::git_stage_args(&pane_id, all, &paths);
        let command = if unstaged { "unstage" } else { "stage" };
        self.git_mutation(command, args);
    }

    /* ----------------- conversations surface (issue #716) --------------- */

    /// Monotonic ms for the store's TTL/throttle math — the same
    /// `memory_epoch` clock the watchdog uses.
    fn conversations_now_ms(&self) -> u64 {
        self.memory_epoch
            .elapsed()
            .as_millis()
            .min(u64::MAX as u128) as u64
    }

    /// `refreshConversations` step 1 — `plugin_list` discovery through
    /// a dialog-correlated client frame. The store's inflight dedup
    /// makes repeat calls cheap; a closed dialog's pending frame is
    /// dropped with `dialog_pending` and its inflight slot is
    /// released by [`Self::drop_dialog_state`].
    fn issue_conversations_refresh(&mut self, machine: &str) {
        let now = self.conversations_now_ms();
        if !self.conversations.begin_refresh(machine, now) {
            return;
        }
        self.dialog_client_frame(
            machine,
            "plugin_list",
            serde_json::Value::Null,
            DialogRequest::ConversationsList {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call capability` — refresh step 2.
    fn issue_conversations_capability(&mut self, machine: &str) {
        self.dialog_plugin_call(
            machine,
            conversations::CONVERSATIONS_PLUGIN_ID,
            "capability",
            Vec::new(),
            None,
            DialogRequest::ConversationsCapability {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call sessions` — refresh step 3; `contract`/`version`
    /// ride the request so the ready status reports the capability
    /// verdict exactly like the TS `cap` closure.
    fn issue_conversations_sessions(&mut self, machine: &str, contract: &str, version: &str) {
        self.dialog_plugin_call(
            machine,
            conversations::CONVERSATIONS_PLUGIN_ID,
            "sessions",
            conversations::sessions_args(false),
            None,
            DialogRequest::ConversationsSessions {
                machine: machine.to_string(),
                contract: contract.to_string(),
                version: version.to_string(),
            },
        );
    }

    /// Open the conversations surface — the `ConversationsSurface`
    /// modal. Session/status truth lives in [`ConversationsStore`];
    /// the dialog state carries expansion/search/show bookkeeping.
    /// The open kicks the same `plugin_list → capability → sessions`
    /// refresh the TS mount effect + store trigger run.
    pub fn open_conversations_dialog(&mut self, machine: &str, window: &mut Window) {
        self.open_dialog(
            DialogState::Conversations(ConversationsDialog::new(machine)),
            window,
        );
        self.issue_conversations_refresh(machine);
    }

    /// Per-render sync — the TS store's snapshot-push refresh reduced
    /// to the dialog-open window: while the surface is mounted, a due
    /// machine refreshes at most once per `SNAPSHOT_REFRESH_MIN_MS`
    /// (the store's own throttle), so continuous herdr activity cannot
    /// become a plugin-CLI spawn storm.
    fn sync_conversations(&mut self) {
        // `onMachines` cleanup — drop store entries for machines the
        // bridge no longer reports.
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        // An empty machine list is "not reported yet", not "all gone" —
        // fixtures/tests mount snapshots without a machine roster.
        if !machines.is_empty() {
            let keep: HashSet<String> =
                machines.iter().filter_map(|m| m.id.clone()).collect();
            self.conversations.prune(&keep);
        }
        let machine = match &self.dialog {
            Some(DialogState::Conversations(d)) => d.machine.clone(),
            _ => return,
        };
        let now = self.conversations_now_ms();
        if self.conversations.refresh_due(&machine, now) {
            self.issue_conversations_refresh(&machine);
        }
    }

    /// Header refresh action — an explicit re-run of the refresh flow
    /// (the store dedups an in-flight one).
    pub fn conversations_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(DialogState::Conversations(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.issue_conversations_refresh(&machine);
        }
        cx.notify();
    }

    /// `SessionRow` expand/collapse — first expansion issues
    /// `history --session-id <key> --limit 100`; collapse keeps the
    /// pages (the TS component state survives collapse too).
    fn conversations_toggle_session(&mut self, session_key: String, cx: &mut Context<Self>) {
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            if d.expanded.remove(&session_key) {
                cx.notify();
                return;
            }
            d.expanded.insert(session_key.clone());
            let requested = d
                .histories
                .get(&session_key)
                .map(|h| h.requested)
                .unwrap_or(false);
            if !requested {
                d.histories.insert(
                    session_key.clone(),
                    conversations::SessionHistory {
                        requested: true,
                        ..Default::default()
                    },
                );
                let opts = conversations::ReadOptions {
                    session_id: Some(session_key.clone()),
                    limit: Some(conversations::HISTORY_PAGE_LIMIT),
                    ..Default::default()
                };
                issue = Some((d.machine.clone(), conversations::history_args(&opts)));
            }
        }
        if let Some((machine, args)) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "history",
                args,
                None,
                DialogRequest::ConversationsHistory {
                    session_key,
                    append: false,
                },
            );
        }
        cx.notify();
    }

    /// `Load more` under a session history — `history --cursor <opaque>`
    /// appends the next page (the cursor is passed back verbatim).
    fn conversations_history_more(&mut self, session_key: String, cx: &mut Context<Self>) {
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            if let Some(hist) = d.histories.get_mut(&session_key) {
                let cursor = hist
                    .pages
                    .last()
                    .filter(|p| p.has_more)
                    .and_then(|p| p.next_cursor.clone());
                if let Some(cursor) = cursor {
                    if !hist.loading_more {
                        hist.loading_more = true;
                        hist.error = None;
                        let opts = conversations::ReadOptions {
                            session_id: Some(session_key.clone()),
                            limit: Some(conversations::HISTORY_PAGE_LIMIT),
                            cursor: Some(cursor.clone()),
                            ..Default::default()
                        };
                        issue = Some((d.machine.clone(), conversations::history_args(&opts)));
                    }
                }
            }
        }
        if let Some((machine, args)) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "history",
                args,
                None,
                DialogRequest::ConversationsHistory {
                    session_key,
                    append: true,
                },
            );
        }
        cx.notify();
    }

    /// Search submit — `search <query> --limit 50`; Enter in the field
    /// and the Search button share this path. Empty/whitespace or an
    /// in-flight search is a silent no-op like the TS `runSearch`.
    fn conversations_search_submit(&mut self, cx: &mut Context<Self>) {
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let query = d.search.query.trim().to_string();
            if query.is_empty() || d.search.loading {
                cx.notify();
                return;
            }
            d.search.loading = true;
            d.search.loading_more = false;
            d.search.error = None;
            let opts = conversations::ReadOptions {
                limit: Some(conversations::SEARCH_PAGE_LIMIT),
                ..Default::default()
            };
            issue = Some((
                d.machine.clone(),
                query.clone(),
                conversations::search_args(&query, &opts),
            ));
        }
        if let Some((machine, query, args)) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "search",
                args,
                None,
                DialogRequest::ConversationsSearch {
                    query,
                    append: false,
                },
            );
        }
        cx.notify();
    }

    /// Search `Load more` — `search <query> --cursor <opaque> --limit 50`
    /// appends the next page.
    fn conversations_search_more(&mut self, cx: &mut Context<Self>) {
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let last = d.search.pages.last();
            let cursor = last
                .filter(|p| p.has_more)
                .and_then(|p| p.next_cursor.clone());
            if let Some(cursor) = cursor {
                if !d.search.loading_more && !d.search.loading {
                    d.search.loading_more = true;
                    d.search.error = None;
                    let query = d.search.query.trim().to_string();
                    let opts = conversations::ReadOptions {
                        limit: Some(conversations::SEARCH_PAGE_LIMIT),
                        cursor: Some(cursor.clone()),
                        ..Default::default()
                    };
                    issue = Some((
                        d.machine.clone(),
                        query.clone(),
                        conversations::search_args(&query, &opts),
                    ));
                }
            }
        }
        if let Some((machine, query, args)) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "search",
                args,
                None,
                DialogRequest::ConversationsSearch {
                    query,
                    append: true,
                },
            );
        }
        cx.notify();
    }

    /// `ShowableEventRow` expand/collapse — first expansion issues
    /// `show <ref> --session-id <key>` scoped to the session like the
    /// TS `ShowDetail` effect; the ref comes from
    /// [`conversations::show_ref`] and is never fabricated.
    fn conversations_toggle_show(
        &mut self,
        session_key: String,
        show_ref: String,
        cx: &mut Context<Self>,
    ) {
        let key = conversations::show_key(&session_key, &show_ref);
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            if !d.open_shows.insert(key.clone()) {
                d.open_shows.remove(&key);
                cx.notify();
                return;
            }
            if !d.shows.contains_key(&key) {
                d.shows
                    .insert(key.clone(), conversations::ConversationsShowState::Loading);
                let opts = conversations::ReadOptions {
                    session_id: Some(session_key.clone()),
                    ..Default::default()
                };
                issue = Some((
                    d.machine.clone(),
                    key.clone(),
                    conversations::show_args(&show_ref, &opts),
                ));
            }
        }
        if let Some((machine, key, args)) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "show",
                args,
                None,
                DialogRequest::ConversationsShow { key },
            );
        }
        cx.notify();
    }

    /// `indexNow` — `plugin_call index` with the bridge-maximum 120 s
    /// timeout, gated on `conversationsSupportsMutation`. Non-
    /// destructive (plugin state only), so no confirm — progress is
    /// the busy label and the result lands as a notice + refresh.
    fn conversations_index(&mut self, cx: &mut Context<Self>) {
        let now = self.conversations_now_ms();
        let mut issue = None;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let machine = d.machine.clone();
            let cap = self.conversations.capability_lookup(&machine, now);
            if d.index_busy
                || conversations::supports_mutation(cap, "index") != Some(true)
            {
                cx.notify();
                return;
            }
            d.index_busy = true;
            issue = Some(machine);
        }
        if let Some(machine) = issue {
            self.dialog_plugin_call(
                &machine,
                conversations::CONVERSATIONS_PLUGIN_ID,
                "index",
                Vec::new(),
                Some(conversations::INDEX_TIMEOUT_MS),
                DialogRequest::ConversationsIndex {
                    machine: machine.clone(),
                },
            );
        }
        cx.notify();
    }

    /* ------------------- usage surface (issue #716) -------------------- */

    /// Monotonic ms for the usage store's TTL/throttle math — same
    /// `memory_epoch` clock as the conversations store.
    fn usage_now_ms(&self) -> u64 {
        self.conversations_now_ms()
    }

    /// `refreshUsage` step 1 — `plugin_list` discovery through a
    /// dialog-correlated client frame; the store's inflight dedup
    /// makes repeat calls cheap.
    fn issue_usage_refresh(&mut self, machine: &str) {
        let now = self.usage_now_ms();
        if !self.usage.begin_refresh(machine, now) {
            return;
        }
        self.dialog_client_frame(
            machine,
            "plugin_list",
            serde_json::Value::Null,
            DialogRequest::UsageList {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call capability` — refresh step 2.
    fn issue_usage_capability(&mut self, machine: &str) {
        self.dialog_plugin_call(
            machine,
            usage::USAGE_PLUGIN_ID,
            "capability",
            Vec::new(),
            None,
            DialogRequest::UsageCapability {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call quota` — refresh step 3 (conversations-index
    /// independent, eager like the TS `refreshUsage` tail).
    fn issue_usage_quota(&mut self, machine: &str, contract: &str, version: &str) {
        self.dialog_plugin_call(
            machine,
            usage::USAGE_PLUGIN_ID,
            "quota",
            usage::quota_args(&usage::QuotaArgs::default()),
            None,
            DialogRequest::UsageQuota {
                machine: machine.to_string(),
                contract: contract.to_string(),
                version: version.to_string(),
            },
        );
    }

    /// Issue the three lazy aggregation reads (`usage`/`cost`/
    /// `divergence`) under the dialog's current debounced options —
    /// the TS per-section `useEffect([machine, options])` fan-out.
    /// Each request carries the options signature so a response that
    /// lands after the filters moved on drops like the TS `cancelled`
    /// cleanup.
    fn issue_usage_sections(&mut self) {
        let (machine, key, args) = match &self.dialog {
            Some(DialogState::Usage(d)) => {
                (d.machine.clone(), d.filters_key(), d.aggregation_args())
            }
            _ => return,
        };
        let argv = usage::aggregation_args(&args);
        for (command, request) in [
            (
                "usage",
                DialogRequest::UsageReport {
                    machine: machine.clone(),
                    key: key.clone(),
                },
            ),
            (
                "cost",
                DialogRequest::UsageCost {
                    machine: machine.clone(),
                    key: key.clone(),
                },
            ),
            (
                "divergence",
                DialogRequest::UsageDivergence {
                    machine: machine.clone(),
                    key: key.clone(),
                },
            ),
        ] {
            self.dialog_plugin_call(
                &machine,
                usage::USAGE_PLUGIN_ID,
                command,
                argv.clone(),
                Some(usage::USAGE_AGGREGATION_TIMEOUT_MS),
                request,
            );
        }
        if let Some(DialogState::Usage(d)) = &mut self.dialog {
            d.note_sections_issued(key);
        }
    }

    /// Open the usage surface — the `UsageSurface` modal. Status/quota
    /// truth lives in [`UsageStore`]; the dialog carries filter,
    /// dimension, capability-probe and section state. The open kicks
    /// the same `plugin_list → capability → quota` refresh the TS
    /// mount effect + store trigger run.
    pub fn open_usage_dialog(&mut self, machine: &str, window: &mut Window) {
        self.open_dialog(DialogState::Usage(UsageDialog::new(machine)), window);
        self.issue_usage_refresh(machine);
    }

    /// Per-render sync — the TS store's snapshot-push refresh reduced
    /// to the dialog-open window (same rule as `sync_conversations`),
    /// plus the debounced section fan-out: the three lazy reads issue
    /// once the surface is visible (ready, or last-known quota during
    /// an unavailable stretch — the TS render gate) and 400 ms after
    /// the last filter edit.
    fn sync_usage(&mut self) {
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        if !machines.is_empty() {
            let keep: HashSet<String> =
                machines.iter().filter_map(|m| m.id.clone()).collect();
            self.usage.prune(&keep);
        }
        let machine = match &self.dialog {
            Some(DialogState::Usage(d)) => d.machine.clone(),
            _ => return,
        };
        let now = self.usage_now_ms();
        if self.usage.refresh_due(&machine, now) {
            self.issue_usage_refresh(&machine);
        }
        let state = self.usage.state(&machine);
        let status_ready = matches!(
            state.and_then(|s| s.status.as_ref()),
            Some(usage::UsageMachineStatus::Ready { .. })
        );
        let has_quota = state.map(|s| s.quota.is_some()).unwrap_or(false);
        if !(status_ready || has_quota) {
            return;
        }
        let due = match &self.dialog {
            Some(DialogState::Usage(d)) => d.sections_due(now).is_some(),
            _ => false,
        };
        if due {
            self.issue_usage_sections();
        }
    }

    /// Header refresh action — an explicit re-run of the refresh flow
    /// (the store dedups an in-flight one). Section reads keep their
    /// issued options like the TS manual refresh, which only touches
    /// the store.
    pub fn usage_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(DialogState::Usage(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.issue_usage_refresh(&machine);
        }
        cx.notify();
    }

    /// Breakdown-dimension selector — local dialog state only, no
    /// refetch (the TS `Select` re-renders the already-fetched report).
    fn usage_set_dimension(&mut self, dimension: usage::UsageBreakdownDimension, cx: &mut Context<Self>) {
        if let Some(DialogState::Usage(d)) = &mut self.dialog {
            d.dimension = dimension;
        }
        cx.notify();
    }

    /* --------------------- rpc_result routing (#667) ------------------- */

    /// Route one correlated `rpc_result` into the open dialog — the
    /// async halves of every `*Dialog`/`usePaneDiagnostics`/surface
    /// effect. Unknown/stale ids were already filtered by
    /// `dialog_pending`; a closed dialog drops the payload (the
    /// `cancelled` flag analogue).
    fn handle_dialog_result(&mut self, request: DialogRequest, result: crate::bridge_host::RpcResultFrame) {
        // Evaluated eagerly — `result` moves into the per-arm
        // handlers, so a borrowing closure cannot outlive the match.
        let error_text = result
            .error_message()
            .map(str::to_string)
            .unwrap_or_else(|| "request failed".to_string());
        let is_wt_remove = matches!(request, DialogRequest::WorktreesRemove);
        match request {
            DialogRequest::MachineFrame => {
                match &mut self.dialog {
                    Some(DialogState::Machine(d)) => {
                        d.busy = false;
                        d.request_id = None;
                        if !result.ok {
                            d.error = Some(error_text);
                        } else {
                            // Success closes the dialog (`onClose` in
                            // the TS `.then`).
                            self.dialog = None;
                        }
                    }
                    _ => {}
                }
            }
            DialogRequest::WorktreesList => {
                if let Some(DialogState::Worktrees(d)) = &mut self.dialog {
                    d.list_request_id = None;
                    if result.ok {
                        match result
                            .result
                            .clone()
                            .and_then(|v| serde_json::from_value::<protocol_codec::WorktreeListResult>(v).ok())
                        {
                            Some(parsed) => {
                                d.entries = parsed.worktrees.unwrap_or_default();
                                if let Some(source) = parsed.source {
                                    d.source_workspace_id = source
                                        .source_workspace_id
                                        .clone()
                                        .or(d.source_workspace_id.clone());
                                    d.repo_name = source.repo_name.clone().or(d.repo_name.clone());
                                }
                                // Fallback exactly like the TS:
                                // `result.source.source_workspace_id ??
                                // workspace.workspace_id`.
                                if d.source_workspace_id.is_none() {
                                    d.source_workspace_id = d.workspace_id.clone();
                                }
                                d.phase = dialogs::WorktreesPhase::Ready;
                                d.list_error = None;
                            }
                            None => {
                                d.phase = dialogs::WorktreesPhase::Failed;
                                d.list_error = Some(
                                    "worktree.list returned an unrecognized document".to_string(),
                                );
                            }
                        }
                    } else {
                        d.phase = dialogs::WorktreesPhase::Failed;
                        d.list_error = Some(error_text);
                    }
                }
            }
            DialogRequest::WorktreesOpen
            | DialogRequest::WorktreesCreate
            | DialogRequest::WorktreesRemove => {
                let is_remove = is_wt_remove;
                if let Some(DialogState::Worktrees(d)) = &mut self.dialog {
                    d.busy = None;
                    if !result.ok {
                        d.error = Some(error_text);
                    } else if is_remove {
                        d.confirm_remove = None;
                    }
                }
                // Mutations refetch the list — `onChanged` reloads in TS.
                if result.ok {
                    if let Some(DialogState::Worktrees(d)) = &self.dialog {
                        if let Some(params) = d.list_params.clone() {
                            let machine = d.machine.clone();
                            self.issue_worktrees_list(&machine, params);
                        }
                    }
                }
            }
            DialogRequest::MessageSendText => {
                if !result.ok {
                    self.message_stage_failed(error_text);
                    return;
                }
                // Stage 2 — `pane.send_keys {keys:["enter"]}` only after
                // send_text succeeded (the TS await chain).
                if let Some(DialogState::PaneMessage(d)) = &self.dialog {
                    let machine = d.machine.clone();
                    let pane_id = d.pane_id.clone();
                    self.dialog_rpc(
                        &machine,
                        "pane.send_keys",
                        serde_json::json!({ "pane_id": pane_id, "keys": ["enter"] }),
                        DialogRequest::MessageSendKeys,
                    );
                    if let Some(DialogState::PaneMessage(cur)) = &mut self.dialog {
                        cur.pending_stage = Some(dialogs::MessageStage::SendKeys);
                    }
                }
            }
            DialogRequest::MessageSendKeys => {
                match &mut self.dialog {
                    Some(DialogState::PaneMessage(d)) => {
                        d.sending = false;
                        d.pending_stage = None;
                        if result.ok {
                            // Sent — the TS closes the dialog.
                            self.dialog = None;
                        } else {
                            d.error = Some(error_text);
                        }
                    }
                    _ => {}
                }
            }
            DialogRequest::DetailsProcess => {
                if let Some(DialogState::PaneDetails(d)) = &mut self.dialog {
                    if result.ok {
                        d.process_info = result
                            .result
                            .clone()
                            .and_then(|v| v.get("process_info").cloned())
                            .and_then(|v| serde_json::from_value(v).ok());
                        d.process_error = None;
                    } else {
                        d.process_error = Some(error_text);
                    }
                }
            }
            DialogRequest::DetailsExplain => {
                if let Some(DialogState::PaneDetails(d)) = &mut self.dialog {
                    if result.ok {
                        d.explain = result
                            .result
                            .clone()
                            .and_then(|v| v.get("explain").cloned());
                    }
                }
            }
            DialogRequest::DetailsRead => {
                if let Some(DialogState::PaneDetails(d)) = &mut self.dialog {
                    if result.ok {
                        if let Some(read) = result.result.as_ref().and_then(|v| v.get("read")) {
                            d.recent_output = read.get("text").and_then(|t| t.as_str()).map(str::to_string);
                            d.output_truncated = read.get("truncated").and_then(|t| t.as_bool()) == Some(true);
                        }
                    }
                }
            }
            DialogRequest::CopyTranscriptPage => self.handle_copy_transcript_page(result, error_text),
            DialogRequest::CopyAgentRead => self.handle_copy_agent_read(result, error_text),
            DialogRequest::GitCapability => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    if result.ok {
                        d.cap = result
                            .result
                            .as_ref()
                            .and_then(git::git_capability_from_doc)
                            .map(GitCapState::Ready)
                            .unwrap_or(GitCapState::Failed);
                    } else {
                        d.cap = GitCapState::Failed;
                    }
                }
                // Files section loads once capability resolves
                // (`supported === true` gate in TS) — and so does the
                // active section's lazy first-load (a section opened
                // while the probe was in flight).
                if let Some(DialogState::Git(d)) = &self.dialog {
                    if d.supports("files") == Some(true) {
                        let machine = d.machine.clone();
                        let pane_id = d.pane_id.clone();
                        self.issue_git_files(&machine, &pane_id);
                    }
                }
                self.git_lazy_load_active();
            }
            DialogRequest::GitStatus => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.status = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_status_from_doc)
                            .map(GitStatusState::Ready)
                            .unwrap_or_else(|| GitStatusState::Unavailable {
                                reason: git::GitUnavailableReason::Incompatible,
                                detail: "git plugin returned an unrecognized status document"
                                    .to_string(),
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        git::git_status_from_error(&classified)
                    };
                }
            }
            DialogRequest::GitFiles => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.files = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_files_from_doc)
                            .map(GitFilesState::Ready)
                            .unwrap_or_else(|| GitFilesState::Error(
                                "git plugin returned an unrecognized files document".to_string(),
                            ))
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitFilesState::Error(git::git_error_text(&classified))
                    };
                }
            }
            DialogRequest::GitDiff { staged, path } => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    // Only adopt the result when it still answers the
                    // current selection (the TS keys fetches by
                    // selection+scope; a stale reply is dropped).
                    if d.diff_staged == staged && d.selected_path == path {
                        d.diff = if result.ok {
                            result
                                .result
                                .as_ref()
                                .and_then(|v| git::git_diff_from_doc(v, git::GitDiffFormat::Patch))
                                .map(GitDiffState::Ready)
                                .unwrap_or_else(|| GitDiffState::Error(
                                    "git plugin returned an unrecognized diff document".to_string(),
                                ))
                        } else {
                            let classified = git::classify_git_error(
                                result.error_code().unwrap_or("git_error"),
                                &error_text,
                            );
                            GitDiffState::Error(git::git_error_text(&classified))
                        };
                    }
                }
            }
            DialogRequest::GitLog { skip } => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    if skip == 0 {
                        d.history.loading = false;
                    } else {
                        d.history.loading_more = false;
                    }
                    if result.ok {
                        match result
                            .result
                            .as_ref()
                            .and_then(git::git_log_from_doc)
                        {
                            Some(log) => {
                                if skip == 0 {
                                    d.history.commits = log.commits;
                                } else {
                                    d.history.commits.extend(log.commits);
                                }
                                d.history.has_more = log.has_more;
                                d.history.loaded = true;
                                d.history.error = None;
                            }
                            None => {
                                d.history.error = Some(
                                    "git plugin returned an unrecognized log document"
                                        .to_string(),
                                );
                                d.history.loaded = true;
                            }
                        }
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        d.history.error = Some(git::git_error_text(&classified));
                        d.history.loaded = true;
                    }
                }
            }
            DialogRequest::GitCompare => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.compare.state = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_compare_from_doc)
                            .map(GitCompareState::Ready)
                            .unwrap_or_else(|| {
                                GitCompareState::Error(
                                    "git plugin returned an unrecognized compare document"
                                        .to_string(),
                                )
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitCompareState::Error(git::git_error_text(&classified))
                    };
                }
            }
            DialogRequest::GitRemote => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.sync.remotes = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_remote_from_doc)
                            .map(GitRemoteState::Ready)
                            .unwrap_or_else(|| {
                                GitRemoteState::Error(
                                    "git plugin returned an unrecognized remote document"
                                        .to_string(),
                                )
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitRemoteState::Error(git::git_error_text(&classified))
                    };
                }
            }
            DialogRequest::GitPrStatus => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.pr.status = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_pr_status_from_doc)
                            .map(GitPrStatusState::Ready)
                            .unwrap_or_else(|| {
                                GitPrStatusState::Error(
                                    "git plugin returned an unrecognized pr status document"
                                        .to_string(),
                                )
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitPrStatusState::Error(git::git_error_text(&classified))
                    };
                }
            }
            DialogRequest::GitPrList => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.pr.list = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_pr_list_from_doc)
                            .map(GitPrListState::Ready)
                            .unwrap_or_else(|| {
                                GitPrListState::Error(
                                    "git plugin returned an unrecognized pr list document"
                                        .to_string(),
                                )
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitPrListState::Error(git::git_error_text(&classified))
                    };
                }
            }
            DialogRequest::GitPrView { number } => {
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.pr.view = if result.ok {
                        result
                            .result
                            .as_ref()
                            .and_then(git::git_pr_view_from_result_doc)
                            .map(GitPrViewState::Ready)
                            .unwrap_or_else(|| {
                                GitPrViewState::Error(
                                    "git plugin returned an unrecognized pr view document"
                                        .to_string(),
                                )
                            })
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        GitPrViewState::Error(git::git_error_text(&classified))
                    };
                    // The render gate compares numbers like the TS
                    // `view.pr.number === selected` check.
                    let _ = number;
                }
            }
            DialogRequest::GitSyncMutation { slot, command } => {
                self.handle_git_sync_mutation(slot, &command, result, error_text);
            }
            DialogRequest::GitMutation { command } => {
                let mut refresh = false;
                if let Some(DialogState::Git(d)) = &mut self.dialog {
                    d.mutation.busy = false;
                    if result.ok {
                        // One-line success notice (`useGitMutation.run`).
                        let notice = if command == "commit" {
                            result
                                .result
                                .as_ref()
                                .and_then(git::git_commit_from_doc)
                                .map(|c| {
                                    if c.summary.is_empty() {
                                        format!("committed {}", c.sha)
                                    } else {
                                        format!("{} {}", c.sha, c.summary)
                                    }
                                })
                                .unwrap_or_else(|| "committed".to_string())
                        } else {
                            let verb = if command == "stage" { "staged" } else { "unstaged" };
                            let count = result
                                .result
                                .as_ref()
                                .and_then(|v| v.get("paths"))
                                .and_then(|p| p.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            format!("{verb} {count} path{}", if count == 1 { "" } else { "s" })
                        };
                        d.mutation.notice = Some(notice);
                        // `onChanged` — refetch status + files below,
                        // after the dialog borrow ends.
                        refresh = true;
                    } else {
                        let classified = git::classify_git_error(
                            result.error_code().unwrap_or("git_error"),
                            &error_text,
                        );
                        d.mutation.error = Some(git::git_error_text(&classified));
                    }
                }
                if refresh {
                    let targets = match &self.dialog {
                        Some(DialogState::Git(d)) => Some((
                            d.machine.clone(),
                            d.pane_id.clone(),
                            d.supports("files") == Some(true),
                        )),
                        _ => None,
                    };
                    if let Some((machine, pane_id, files)) = targets {
                        self.issue_git_status(&machine, &pane_id);
                        if files {
                            self.issue_git_files(&machine, &pane_id);
                        }
                    }
                }
            }
            DialogRequest::ConversationsList { machine } => {
                self.handle_conversations_list(machine, result, error_text);
            }
            DialogRequest::ConversationsCapability { machine } => {
                self.handle_conversations_capability(machine, result, error_text);
            }
            DialogRequest::ConversationsSessions {
                machine,
                contract,
                version,
            } => {
                self.handle_conversations_sessions(machine, contract, version, result, error_text);
            }
            DialogRequest::ConversationsHistory {
                session_key,
                append,
            } => {
                self.handle_conversations_history(session_key, append, result, error_text);
            }
            DialogRequest::ConversationsSearch { query, append } => {
                self.handle_conversations_search(query, append, result, error_text);
            }
            DialogRequest::ConversationsShow { key } => {
                self.handle_conversations_show(key, result, error_text);
            }
            DialogRequest::ConversationsIndex { machine } => {
                self.handle_conversations_index(machine, result, error_text);
            }
            DialogRequest::UsageList { machine } => {
                self.handle_usage_list(machine, result, error_text);
            }
            DialogRequest::UsageCapability { machine } => {
                self.handle_usage_capability(machine, result, error_text);
            }
            DialogRequest::UsageQuota {
                machine,
                contract,
                version,
            } => {
                self.handle_usage_quota(machine, contract, version, result, error_text);
            }
            DialogRequest::UsageReport { machine, key } => {
                self.handle_usage_report(machine, key, result, error_text);
            }
            DialogRequest::UsageCost { machine, key } => {
                self.handle_usage_cost(machine, key, result, error_text);
            }
            DialogRequest::UsageDivergence { machine, key } => {
                self.handle_usage_divergence(machine, key, result, error_text);
            }
            DialogRequest::HandoffsList { machine } => {
                self.handle_handoffs_list(machine, result, error_text);
            }
            DialogRequest::HandoffsCapability { machine } => {
                self.handle_handoffs_capability(machine, result, error_text);
            }
            DialogRequest::HandoffsRegistry {
                machine,
                contract,
                version,
            } => {
                self.handle_handoffs_registry(machine, contract, version, result, error_text);
            }
            DialogRequest::HandoffsFilteredList { machine, key } => {
                self.handle_handoffs_filtered_list(machine, key, result, error_text);
            }
            DialogRequest::HandoffsStatus { machine, key } => {
                self.handle_handoffs_status(machine, key, result, error_text);
            }
            DialogRequest::HandoffsResumeInfo { machine } => {
                self.handle_handoffs_resume_info(machine, result, error_text);
            }
            DialogRequest::HandoffsProbe { machine } => {
                self.handle_handoffs_probe(machine, result, error_text);
            }
            DialogRequest::HandoffsMutation {
                machine,
                command,
                key,
            } => {
                self.handle_handoffs_mutation(machine, command, key, result, error_text);
            }
        }
    }

    /* ---------------- conversations rpc_result handlers (#716) --------- */

    /// Bridge error triple for the conversations handlers — the same
    /// `code`/`message`/`fields` extraction every plugin surface uses.
    fn conversations_error_parts(
        result: &crate::bridge_host::RpcResultFrame,
    ) -> (String, String, Option<Value>) {
        let code = result
            .error_code()
            .unwrap_or("plugin_error")
            .to_string();
        let detail = result.error_message().unwrap_or("").to_string();
        let fields = result
            .error
            .as_ref()
            .and_then(|e| e.get("fields"))
            .cloned();
        (code, detail, fields)
    }

    /// Classified failure tail shared by the refresh steps —
    /// `apply_unavailable` + inflight release.
    fn conversations_refresh_failed(&mut self, machine: &str, code: &str, detail: &str) {
        let classified = conversations::classify_conversations_error(code, detail);
        let detail = if classified.detail.is_empty() {
            None
        } else {
            Some(classified.detail)
        };
        self.conversations
            .apply_unavailable(machine, classified.reason, detail);
        self.conversations.end_refresh(machine);
    }

    /// Refresh step 1 result — `plugin_list` discovery: missing →
    /// `not_installed`, disabled → `disabled`, `plugin_herdr_skew` →
    /// `incompatible`, otherwise the capability probe fires (the TS
    /// `refreshConversations` gate chain).
    fn handle_conversations_list(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Conversations(_))) {
            self.conversations.end_refresh(&machine);
            return;
        }
        if !result.ok {
            let (code, detail, _fields) = Self::conversations_error_parts(&result);
            let _ = error_text;
            self.conversations_refresh_failed(&machine, &code, &detail);
            return;
        }
        let entries = plugins::parse_plugin_list(result.result.as_ref());
        let Some(entries) = entries else {
            self.conversations.apply_unavailable(
                &machine,
                conversations::ConversationsUnavailableReason::Error,
                Some("plugin_list returned an unrecognized document".to_string()),
            );
            self.conversations.end_refresh(&machine);
            return;
        };
        let entry = entries
            .iter()
            .find(|e| e.plugin_id == conversations::CONVERSATIONS_PLUGIN_ID)
            .cloned();
        let Some(entry) = entry else {
            self.conversations.apply_unavailable(
                &machine,
                conversations::ConversationsUnavailableReason::NotInstalled,
                None,
            );
            self.conversations.end_refresh(&machine);
            return;
        };
        if !entry.enabled {
            self.conversations.apply_unavailable(
                &machine,
                conversations::ConversationsUnavailableReason::Disabled,
                Some(entry.plugin_id.clone()),
            );
            self.conversations.end_refresh(&machine);
            return;
        }
        let skew = herdr_bridge::plugins::plugin_herdr_skew(
            entry.min_herdr_version.as_deref(),
            self.machine_version(&machine).as_deref(),
        );
        if let Some(detail) = skew {
            self.conversations.apply_unavailable(
                &machine,
                conversations::ConversationsUnavailableReason::Incompatible,
                Some(detail),
            );
            self.conversations.end_refresh(&machine);
            return;
        }
        self.issue_conversations_capability(&machine);
    }

    /// Refresh step 2 result — `capability`: `capabilityOk` (contract
    /// prefix + required commands) gates the `sessions` call; the
    /// parsed document also feeds the surface's `supports`/
    /// `supportsMutation` TTL cache like `conversationsCapability`.
    fn handle_conversations_capability(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Conversations(_))) {
            self.conversations.end_refresh(&machine);
            return;
        }
        let now = self.conversations_now_ms();
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            if let Some((contract, version)) = conversations::capability_ok(&doc) {
                let cap = conversations::capability_from_doc(&doc);
                self.conversations.cache_capability(&machine, cap, now);
                self.issue_conversations_sessions(&machine, &contract, &version);
                return;
            }
            let detail = doc
                .get("contract")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.conversations.cache_capability(&machine, None, now);
            self.conversations.apply_unavailable(
                &machine,
                conversations::ConversationsUnavailableReason::Incompatible,
                detail,
            );
            self.conversations.end_refresh(&machine);
            return;
        }
        let (code, detail, fields) = Self::conversations_error_parts(&result);
        let _ = error_text;
        self.conversations.cache_capability(&machine, None, now);
        let classified = conversations::classify_conversations_error(&code, &detail);
        let detail = if classified.detail.is_empty() {
            None
        } else {
            Some(classified.detail)
        };
        self.conversations
            .apply_unavailable(&machine, classified.reason, detail);
        self.conversations.end_refresh(&machine);
        let _ = fields;
    }

    /// Refresh step 3 result — `sessions`: ready status + the parsed
    /// list; a malformed document is the TS `badOutput` (`plugin_bad_output`
    /// → incompatible), never a fabricated empty list.
    fn handle_conversations_sessions(
        &mut self,
        machine: String,
        contract: String,
        version: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Conversations(_))) {
            self.conversations.end_refresh(&machine);
            return;
        }
        if result.ok {
            match result
                .result
                .as_ref()
                .and_then(conversations::sessions_from_doc)
            {
                Some(sessions) => {
                    self.conversations
                        .apply_ready(&machine, contract, version, sessions);
                    self.conversations.end_refresh(&machine);
                }
                None => {
                    let classified = conversations::classify_conversations_error(
                        "plugin_bad_output",
                        "conversations plugin returned an unrecognized sessions document",
                    );
                    self.conversations.apply_unavailable(
                        &machine,
                        classified.reason,
                        Some(classified.detail),
                    );
                    self.conversations.end_refresh(&machine);
                }
            }
            return;
        }
        let (code, detail, fields) = Self::conversations_error_parts(&result);
        let _ = error_text;
        let classified = conversations::classify_conversations_error(&code, &detail);
        let detail = if classified.detail.is_empty() {
            None
        } else {
            Some(classified.detail)
        };
        self.conversations
            .apply_unavailable(&machine, classified.reason, detail);
        self.conversations.end_refresh(&machine);
        let _ = fields;
    }

    /// `history` page result — replace on page one, append on
    /// `--cursor` pages; errors render verbatim in the session block.
    fn handle_conversations_history(
        &mut self,
        session_key: String,
        append: bool,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let hist = d.histories.entry(session_key).or_default();
            hist.loading_more = false;
            if result.ok {
                match result
                    .result
                    .as_ref()
                    .and_then(conversations::history_from_doc)
                {
                    Some(page) => {
                        if append {
                            hist.pages.push(page);
                        } else {
                            hist.pages = vec![page];
                        }
                        hist.error = None;
                    }
                    None => {
                        hist.error = Some(
                            "conversations plugin returned an unrecognized history document"
                                .to_string(),
                        );
                    }
                }
            } else {
                let (code, detail, fields) = Self::conversations_error_parts(&result);
                hist.error = Some(conversations::error_text(
                    &code,
                    &detail,
                    fields.as_ref(),
                ));
            }
        }
    }

    /// `search` page result — `searched` only updates on success like
    /// the TS `setSearched(q)` inside `.then`.
    fn handle_conversations_search(
        &mut self,
        query: String,
        append: bool,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let search = &mut d.search;
            search.loading = false;
            search.loading_more = false;
            if result.ok {
                match result
                    .result
                    .as_ref()
                    .and_then(conversations::search_from_doc)
                {
                    Some(page) => {
                        search.searched = Some(query);
                        if append {
                            search.pages.push(page);
                        } else {
                            search.pages = vec![page];
                        }
                        search.error = None;
                    }
                    None => {
                        search.error = Some(
                            "conversations plugin returned an unrecognized search document"
                                .to_string(),
                        );
                    }
                }
            } else {
                let (code, detail, fields) = Self::conversations_error_parts(&result);
                search.error = Some(conversations::error_text(
                    &code,
                    &detail,
                    fields.as_ref(),
                ));
            }
        }
    }

    /// `show` resolution result — stored under the `show_key` the
    /// expanded row reads.
    fn handle_conversations_show(
        &mut self,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            let state = if result.ok {
                match result
                    .result
                    .as_ref()
                    .and_then(conversations::show_from_doc)
                {
                    Some(page) => conversations::ConversationsShowState::Ready(page),
                    None => conversations::ConversationsShowState::Error(
                        "conversations plugin returned an unrecognized show document".to_string(),
                    ),
                }
            } else {
                let (code, detail, fields) = Self::conversations_error_parts(&result);
                conversations::ConversationsShowState::Error(conversations::error_text(
                    &code,
                    &detail,
                    fields.as_ref(),
                ))
            };
            d.shows.insert(key, state);
        }
    }

    /// `index` result — the TS `pushNotice` pair: info with the
    /// plugin-reported counts on success (then a session refresh),
    /// error "Index failed" + classified text on failure.
    fn handle_conversations_index(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if let Some(DialogState::Conversations(d)) = &mut self.dialog {
            d.index_busy = false;
        }
        if result.ok {
            match result
                .result
                .as_ref()
                .and_then(conversations::index_from_doc)
            {
                Some(summary) => {
                    self.notice_store.push(crate::notices::NoticeDraft {
                        kind: NoticeKind::Info,
                        status: None,
                        agent: None,
                        title: conversations::index_notice_text(&summary),
                        body: None,
                        context: None,
                        action: None,
                    });
                    self.issue_conversations_refresh(&machine);
                }
                None => {
                    let _ = error_text;
                    self.notice_store.push(crate::notices::NoticeDraft {
                        kind: NoticeKind::Error,
                        status: None,
                        agent: None,
                        title: "Index failed".to_string(),
                        body: Some(conversations::error_text(
                            "plugin_bad_output",
                            "conversations plugin returned an unrecognized index document",
                            None,
                        )),
                        context: None,
                        action: None,
                    });
                }
            }
            return;
        }
        let (code, detail, fields) = Self::conversations_error_parts(&result);
        let _ = error_text;
        self.notice_store.push(crate::notices::NoticeDraft {
            kind: NoticeKind::Error,
            status: None,
            agent: None,
            title: "Index failed".to_string(),
            body: Some(conversations::error_text(&code, &detail, fields.as_ref())),
            context: None,
            action: None,
        });
    }

    /* ----------------- usage rpc_result handlers (#716) ---------------- */

    /// Classified failure tail shared by the usage refresh steps —
    /// `apply_unavailable` + inflight release.
    fn usage_refresh_failed(&mut self, machine: &str, code: &str, detail: &str) {
        let classified = usage::classify_usage_error(code, detail);
        let detail = if classified.detail.is_empty() {
            None
        } else {
            Some(classified.detail)
        };
        self.usage
            .apply_unavailable(machine, classified.reason, detail);
        self.usage.end_refresh(machine);
    }

    /// Refresh step 1 result — `plugin_list` discovery: missing →
    /// `not_installed`, disabled → `disabled`, skew → `incompatible`,
    /// otherwise the capability probe fires (the TS
    /// `refreshUsage` gate chain).
    fn handle_usage_list(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Usage(_))) {
            self.usage.end_refresh(&machine);
            return;
        }
        if !result.ok {
            let (code, detail, _fields) = Self::conversations_error_parts(&result);
            let _ = error_text;
            self.usage_refresh_failed(&machine, &code, &detail);
            return;
        }
        let entries = plugins::parse_plugin_list(result.result.as_ref());
        let Some(entries) = entries else {
            self.usage.apply_unavailable(
                &machine,
                usage::UsageUnavailableReason::Error,
                Some("plugin_list returned an unrecognized document".to_string()),
            );
            self.usage.end_refresh(&machine);
            return;
        };
        let entry = entries
            .iter()
            .find(|e| e.plugin_id == usage::USAGE_PLUGIN_ID)
            .cloned();
        let Some(entry) = entry else {
            self.usage.apply_unavailable(
                &machine,
                usage::UsageUnavailableReason::NotInstalled,
                None,
            );
            self.usage.end_refresh(&machine);
            return;
        };
        if !entry.enabled {
            self.usage.apply_unavailable(
                &machine,
                usage::UsageUnavailableReason::Disabled,
                Some(entry.plugin_id.clone()),
            );
            self.usage.end_refresh(&machine);
            return;
        }
        let skew = herdr_bridge::plugins::plugin_herdr_skew(
            entry.min_herdr_version.as_deref(),
            self.machine_version(&machine).as_deref(),
        );
        if let Some(detail) = skew {
            self.usage.apply_unavailable(
                &machine,
                usage::UsageUnavailableReason::Incompatible,
                Some(detail),
            );
            self.usage.end_refresh(&machine);
            return;
        }
        self.issue_usage_capability(&machine);
    }

    /// Refresh step 2 result — `capability`: `capabilityOk` (contract
    /// prefix + all four required commands) gates the `quota` call;
    /// the parsed document feeds the store's TTL cache and the
    /// dialog's index-availability probe.
    fn handle_usage_capability(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Usage(_))) {
            self.usage.end_refresh(&machine);
            return;
        }
        let now = self.usage_now_ms();
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            if let Some((contract, version)) = usage::capability_ok(&doc) {
                let cap = usage::capability_from_doc(&doc);
                self.usage.cache_capability(&machine, cap.clone(), now);
                self.usage
                    .apply_ready_kept(&machine, contract.clone(), version.clone());
                if let Some(DialogState::Usage(d)) = &mut self.dialog {
                    d.capability = match cap {
                        Some(c) => usage::UsageCapabilityProbe::Ready(c),
                        None => usage::UsageCapabilityProbe::Failed,
                    };
                }
                self.issue_usage_quota(&machine, &contract, &version);
                return;
            }
            let detail = doc
                .get("contract")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.usage.cache_capability(&machine, None, now);
            self.usage.apply_unavailable(
                &machine,
                usage::UsageUnavailableReason::Incompatible,
                detail,
            );
            if let Some(DialogState::Usage(d)) = &mut self.dialog {
                d.capability = usage::UsageCapabilityProbe::Failed;
            }
            self.usage.end_refresh(&machine);
            return;
        }
        let (code, detail, _fields) = Self::conversations_error_parts(&result);
        let _ = error_text;
        self.usage.cache_capability(&machine, None, now);
        if let Some(DialogState::Usage(d)) = &mut self.dialog {
            d.capability = usage::UsageCapabilityProbe::Failed;
        }
        self.usage_refresh_failed(&machine, &code, &detail);
    }

    /// Refresh step 3 result — `quota`: success applies the parsed
    /// report; failure keeps the machine `ready` with `quota_error`
    /// set (the TS `quotaError` semantics — the index-dependent
    /// sections may still work). Either way the refresh settles.
    fn handle_usage_quota(
        &mut self,
        machine: String,
        contract: String,
        version: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        if !matches!(self.dialog, Some(DialogState::Usage(_))) {
            self.usage.end_refresh(&machine);
            return;
        }
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            match usage::quota_from_doc(&doc) {
                Some(report) => {
                    self.usage
                        .apply_quota(&machine, contract, version, report);
                }
                None => {
                    let info = usage::describe_usage_error(
                        "plugin_bad_output",
                        "usage plugin returned an unrecognized quota document",
                        None,
                    );
                    self.usage
                        .apply_quota_error(&machine, contract, version, info);
                }
            }
        } else {
            let (code, detail, fields) = Self::conversations_error_parts(&result);
            let info = usage::describe_usage_error(&code, &detail, fields.as_ref());
            self.usage
                .apply_quota_error(&machine, contract, version, info);
        }
        self.usage.end_refresh(&machine);
    }

    /// Shared staleness gate for the three lazy aggregation reads:
    /// the dialog must still target `machine` and the issued options
    /// signature must still match the current filters — the TS
    /// `cancelled` cleanup. Returns the error info on bridge failure
    /// (or `plugin_bad_output` on an unparseable document), `None`
    /// when the response is stale or the caller should apply `doc`.
    fn usage_section_gate(
        &self,
        machine: &str,
        key: &str,
        result: &crate::bridge_host::RpcResultFrame,
    ) -> Result<Option<Value>, usage::UsageErrorInfo> {
        let Some(DialogState::Usage(d)) = &self.dialog else {
            return Ok(None);
        };
        if d.machine != machine || d.filters_key() != key {
            return Ok(None);
        }
        if !result.ok {
            let (code, detail, fields) = Self::conversations_error_parts(result);
            return Err(usage::describe_usage_error(&code, &detail, fields.as_ref()));
        }
        let doc = result.result.clone().unwrap_or(Value::Null);
        // Parse validity is checked by the caller's `*_from_doc`; a
        // `None` parse maps to the TS `badOutput` throw — the caller
        // surfaces it as the same `plugin_bad_output` classification.
        Ok(Some(doc))
    }

    /// `usage` result — applies the parsed report or the section
    /// error into `d.usage` (stale responses drop).
    fn handle_usage_report(
        &mut self,
        machine: String,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        let outcome = self.usage_section_gate(&machine, &key, &result);
        let Some(DialogState::Usage(d)) = &mut self.dialog else {
            return;
        };
        if d.machine != machine || d.filters_key() != key {
            return;
        }
        match outcome {
            Err(info) => d.usage.error = Some(info),
            Ok(None) => {}
            Ok(Some(doc)) => match usage::usage_report_from_doc(&doc) {
                Some(report) => {
                    d.usage.report = Some(report);
                    d.usage.error = None;
                }
                None => {
                    d.usage.error = Some(usage::describe_usage_error(
                        "plugin_bad_output",
                        "usage plugin returned an unrecognized usage document",
                        None,
                    ));
                }
            },
        }
    }

    /// `cost` result — same stale gate; the estimate block rides
    /// `d.cost` verbatim.
    fn handle_usage_cost(
        &mut self,
        machine: String,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        let outcome = self.usage_section_gate(&machine, &key, &result);
        let Some(DialogState::Usage(d)) = &mut self.dialog else {
            return;
        };
        if d.machine != machine || d.filters_key() != key {
            return;
        }
        match outcome {
            Err(info) => d.cost.error = Some(info),
            Ok(None) => {}
            Ok(Some(doc)) => match usage::usage_cost_from_doc(&doc) {
                Some(report) => {
                    d.cost.report = Some(report);
                    d.cost.error = None;
                }
                None => {
                    d.cost.error = Some(usage::describe_usage_error(
                        "plugin_bad_output",
                        "usage plugin returned an unrecognized cost document",
                        None,
                    ));
                }
            },
        }
    }

    /// `divergence` result — same stale gate.
    fn handle_usage_divergence(
        &mut self,
        machine: String,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        let outcome = self.usage_section_gate(&machine, &key, &result);
        let Some(DialogState::Usage(d)) = &mut self.dialog else {
            return;
        };
        if d.machine != machine || d.filters_key() != key {
            return;
        }
        match outcome {
            Err(info) => d.divergence.error = Some(info),
            Ok(None) => {}
            Ok(Some(doc)) => match usage::divergence_from_doc(&doc) {
                Some(report) => {
                    d.divergence.report = Some(report);
                    d.divergence.error = None;
                }
                None => {
                    d.divergence.error = Some(usage::describe_usage_error(
                        "plugin_bad_output",
                        "usage plugin returned an unrecognized divergence document",
                        None,
                    ));
                }
            },
        }
    }

    /* ----------------- handoffs surface (issue #716) ------------------ */

    /// Monotonic ms for the handoffs store's TTL/throttle math — same
    /// `memory_epoch` clock as the sibling plugin stores.
    fn handoffs_now_ms(&self) -> u64 {
        self.conversations_now_ms()
    }

    /// `refreshHandoffs` step 1 — `plugin_list` discovery through a
    /// dialog-correlated client frame; the store's inflight dedup
    /// makes repeat calls cheap.
    fn issue_handoffs_refresh(&mut self, machine: &str) {
        let now = self.handoffs_now_ms();
        if !self.handoffs.begin_refresh(machine, now) {
            return;
        }
        self.dialog_client_frame(
            machine,
            "plugin_list",
            serde_json::Value::Null,
            DialogRequest::HandoffsList {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call capability` — refresh step 2 (`capabilityOk`
    /// gates the `list` call; the result is NOT written to the
    /// surface probe cache — the TS keeps the two paths separate).
    fn issue_handoffs_capability(&mut self, machine: &str) {
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "capability",
            Vec::new(),
            None,
            DialogRequest::HandoffsCapability {
                machine: machine.to_string(),
            },
        );
    }

    /// `plugin_call list --limit 500` — refresh step 3 (the contract
    /// maximum so `truncated` is rare; still rendered verbatim).
    fn issue_handoffs_registry(&mut self, machine: &str, contract: &str, version: &str) {
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "list",
            handoffs::list_args(&handoffs::ListArgs {
                status: None,
                limit: Some(500.0),
            }),
            None,
            DialogRequest::HandoffsRegistry {
                machine: machine.to_string(),
                contract: contract.to_string(),
                version: version.to_string(),
            },
        );
    }

    /// Lazy `list --status <filter> --limit 500` — the TS status-filter
    /// effect; `key` is the issued filter signature for staleness.
    fn issue_handoffs_filtered(&mut self, machine: &str, key: &str) {
        let Some(DialogState::Handoffs(d)) = &self.dialog else {
            return;
        };
        if d.machine != machine {
            return;
        }
        let status = d.status_filter.clone();
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "list",
            handoffs::list_args(&handoffs::ListArgs {
                status: Some(status),
                limit: Some(500.0),
            }),
            None,
            DialogRequest::HandoffsFilteredList {
                machine: machine.to_string(),
                key: key.to_string(),
            },
        );
    }

    /// `plugin_call status <id> --no-reconcile` — the on-demand detail
    /// read (resolves payload refs through owner plugin CLIs; can be
    /// slow, so the bridge default timeout stands).
    fn issue_handoffs_status(&mut self, machine: &str, key: &str) {
        let Some(id) = self
            .dialog
            .as_ref()
            .and_then(|d| match d {
                DialogState::Handoffs(d) => d.selected_id.clone(),
                _ => None,
            })
        else {
            return;
        };
        let args = handoffs::status_args(&id);
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "status",
            args,
            None,
            DialogRequest::HandoffsStatus {
                machine: machine.to_string(),
                key: key.to_string(),
            },
        );
    }

    /// `plugin_call resume-info` — the collapsible provider table.
    fn issue_handoffs_resume(&mut self, machine: &str) {
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "resume-info",
            Vec::new(),
            None,
            DialogRequest::HandoffsResumeInfo {
                machine: machine.to_string(),
            },
        );
    }

    /// Surface `handoffCapability` probe — the TTL-cached capability
    /// document feeding `handoffsSupports`/`supportsMutation`. A
    /// valid cache entry applies without a request.
    fn ensure_handoffs_probe(&mut self) {
        let now = self.handoffs_now_ms();
        let machine = match &self.dialog {
            Some(DialogState::Handoffs(d)) => d.machine.clone(),
            _ => return,
        };
        let probing = match &self.dialog {
            Some(DialogState::Handoffs(d)) => {
                matches!(d.capability, handoffs::HandoffCapabilityProbe::Probing)
            }
            _ => false,
        };
        if !probing {
            return;
        }
        if let Some(cached) = self.handoffs.cached_capability(&machine, now) {
            if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
                d.capability = match cached {
                    Some(cap) => handoffs::HandoffCapabilityProbe::Ready(cap),
                    None => handoffs::HandoffCapabilityProbe::Failed,
                };
            }
            return;
        }
        if !self.handoffs.begin_capability_probe(&machine) {
            return;
        }
        self.dialog_plugin_call(
            &machine,
            handoffs::HANDOFF_PLUGIN_ID,
            "capability",
            Vec::new(),
            None,
            DialogRequest::HandoffsProbe {
                machine: machine.clone(),
            },
        );
    }

    /// `plugin_call execute|delegate|merge-back` — the mutation
    /// submit; 120 s timeout like `MUTATION_TIMEOUT_MS`. `key` is the
    /// `machine\nrecord\nnonce` signature carried on the request.
    fn issue_handoffs_mutation(&mut self, machine: &str, command: &str, key: &str, args: Vec<String>) {
        self.dialog_plugin_call(
            machine,
            handoffs::HANDOFF_PLUGIN_ID,
            command,
            args,
            Some(handoffs::MUTATION_TIMEOUT_MS),
            DialogRequest::HandoffsMutation {
                machine: machine.to_string(),
                command: command.to_string(),
                key: key.to_string(),
            },
        );
    }

    /// Open the handoffs surface — the `HandoffsSurface` modal. The
    /// open kicks the same `plugin_list → capability → list` refresh
    /// plus the surface `handoffCapability` probe the TS mount effects
    /// run.
    pub fn open_handoffs_dialog(&mut self, machine: &str, window: &mut Window) {
        self.open_dialog(DialogState::Handoffs(HandoffDialog::new(machine)), window);
        self.issue_handoffs_refresh(machine);
        self.ensure_handoffs_probe();
    }

    /// Per-render sync — the TS store's snapshot-push refresh reduced
    /// to the dialog-open window (same rule as `sync_usage`), plus the
    /// lazy surface fetches: the status-filter `list --status`, the
    /// record-detail `status` read and the resume-info table each fire
    /// once their due key differs from the issued one.
    fn sync_handoffs(&mut self) {
        let machines = match &self.data {
            DataSource::Live(b) => &b.machines,
            DataSource::Fixture(f) => &f.machines,
        };
        if !machines.is_empty() {
            let keep: HashSet<String> =
                machines.iter().filter_map(|m| m.id.clone()).collect();
            self.handoffs.prune(&keep);
        }
        let machine = match &self.dialog {
            Some(DialogState::Handoffs(d)) => d.machine.clone(),
            _ => return,
        };
        let now = self.handoffs_now_ms();
        if self.handoffs.refresh_due(&machine, now) {
            self.issue_handoffs_refresh(&machine);
        }
        self.ensure_handoffs_probe();
        let (filtered_key, detail_key, resume_due) = match &self.dialog {
            Some(DialogState::Handoffs(d)) => {
                (d.filtered_due(), d.detail_due(), d.resume_due())
            }
            _ => (None, None, false),
        };
        if let Some(key) = filtered_key {
            self.issue_handoffs_filtered(&machine, &key);
            if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
                d.note_filtered_issued(key);
            }
        }
        if let Some(key) = detail_key {
            self.issue_handoffs_status(&machine, &key);
            if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
                d.note_detail_started(&key);
            }
        }
        if resume_due {
            self.issue_handoffs_resume(&machine);
            if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
                d.begin_resume();
            }
        }
    }

    /// Header refresh action — an explicit re-run of the refresh flow
    /// (the store dedups an in-flight one). Filtered/detail/resume
    /// reads keep their issued keys like the TS manual refresh, which
    /// only touches the store.
    pub fn handoffs_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &self.dialog {
            let machine = d.machine.clone();
            self.issue_handoffs_refresh(&machine);
        }
        cx.notify();
    }

    /// Status-filter select — `"all"` clears the lazy refetch (the
    /// store list is the unfiltered view); a real status arms the
    /// `list --status` fetch via `sync_handoffs`.
    fn handoffs_set_status_filter(&mut self, status: &str, cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            if d.status_filter != status {
                d.status_filter = status.to_string();
                if status == "all" {
                    d.filtered = None;
                    d.issued_filter_key = None;
                }
            }
        }
        cx.notify();
    }

    /// `HandoffRow.onSelect` — toggle the record detail like the TS
    /// `setSelectedId(current === item.id ? null : item.id)`.
    fn handoffs_select(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            d.selected_id = if d.selected_id.as_deref() == Some(id) {
                None
            } else {
                Some(id.to_string())
            };
            if d.selected_id.is_none() {
                d.detail = None;
            }
        }
        cx.notify();
    }

    /// Lineage parent/child navigation — `onSelectChild` selects the
    /// linked record id (empty ids are ignored like the TS guard).
    fn handoffs_select_child(&mut self, id: &str, cx: &mut Context<Self>) {
        if id.is_empty() {
            return;
        }
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            d.selected_id = Some(id.to_string());
            d.detail = None;
        }
        cx.notify();
    }

    /// `ResumeInfoSection` toggle — opens fetches on first open.
    fn handoffs_toggle_resume(&mut self, cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            d.toggle_resume();
        }
        cx.notify();
    }

    /// Open the mutation confirmation for `action` against the open
    /// record — gated on `handoffsSupportsMutation` and the record
    /// shape like `HandoffActions` (`execute` needs pending/ready,
    /// `merge-back` needs a lineage link).
    fn handoffs_open_mutation(&mut self, action: handoffs::HandoffMutationAction, cx: &mut Context<Self>) {
        let now = self.handoffs_now_ms();
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            let machine = d.machine.clone();
            let cap = self
                .handoffs
                .capability_lookup(&machine, now)
                .or_else(|| d.capability_lookup());
            let command = action.command();
            if handoffs::supports_mutation(cap, command) != Some(true) {
                cx.notify();
                return;
            }
            // Record-shape gates need the detail report.
            let record = d
                .detail
                .as_ref()
                .and_then(|det| det.report.as_ref())
                .map(|r| &r.handoff);
            let allowed = match action {
                handoffs::HandoffMutationAction::Execute => record.is_some_and(|r| {
                    r.status == "pending" || r.status == "ready"
                }),
                handoffs::HandoffMutationAction::Delegate => record.is_some(),
                handoffs::HandoffMutationAction::MergeBack => record
                    .is_some_and(|r| r.relationship.is_some()),
            };
            if allowed && d.mutation.is_none() {
                d.mutation = Some(handoffs::HandoffMutationForm::new(action));
            }
        }
        cx.notify();
    }

    /// Close the mutation form (blocked while `busy`, like the TS
    /// `close()` guard).
    fn handoffs_close_mutation(&mut self, cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            if d.mutation.as_ref().is_some_and(|m| !m.busy) {
                d.mutation = None;
            }
        }
        cx.notify();
    }

    /// Mutation form text edit — routed through `dialog_edit` like
    /// every other dialog field.
    fn handoffs_mutation_edit(&mut self, f: impl FnOnce(&mut handoffs::HandoffMutationForm), cx: &mut Context<Self>) {
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            if let Some(m) = &mut d.mutation {
                f(m);
            }
        }
        cx.notify();
    }

    /// Mutation target-surface select — option buttons cycle the
    /// `targetMode` value.
    fn handoffs_mutation_set_target(&mut self, mode: handoffs::HandoffTargetMode, cx: &mut Context<Self>) {
        self.handoffs_mutation_edit(|m| m.target_mode = mode, cx);
    }

    /// Mutation strategy select (delegate only).
    fn handoffs_mutation_set_strategy(&mut self, strategy: &str, cx: &mut Context<Self>) {
        let strategy = strategy.to_string();
        self.handoffs_mutation_edit(move |m| m.strategy = strategy, cx);
    }

    /// Mutation boolean toggles — `cleanupOnFailure` / `noExecute`.
    fn handoffs_mutation_toggle(&mut self, cleanup: bool, cx: &mut Context<Self>) {
        self.handoffs_mutation_edit(
            |m| {
                if cleanup {
                    m.cleanup_on_failure = !m.cleanup_on_failure;
                } else {
                    m.no_execute = !m.no_execute;
                }
            },
            cx,
        );
    }

    /// `HandoffMutationDialog.submit` — validates the form, marks
    /// busy, builds the action argv and issues the `plugin_call`.
    /// The record id comes from the open detail report (falling back
    /// to the selection id like the TS `record.id`).
    fn handoffs_mutation_submit(&mut self, cx: &mut Context<Self>) {
        let mut issue: Option<(String, String, String, Vec<String>)> = None;
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            let Some(m) = &mut d.mutation else {
                cx.notify();
                return;
            };
            if m.busy || m.result.is_some() || !m.form_valid() {
                cx.notify();
                return;
            }
            let record_id = d
                .detail
                .as_ref()
                .and_then(|det| det.report.as_ref())
                .map(|r| r.handoff.id.clone())
                .or_else(|| d.selected_id.clone());
            let Some(record_id) = record_id else {
                cx.notify();
                return;
            };
            m.busy = true;
            m.error = None;
            let key = format!("{}\n{}\n{}", d.machine, record_id, d.detail_nonce);
            let args = m.mutation_args(&record_id);
            issue = Some((d.machine.clone(), m.action.command().to_string(), key, args));
        }
        if let Some((machine, command, key, args)) = issue {
            self.issue_handoffs_mutation(&machine, &command, &key, args);
        }
        cx.notify();
    }

    /* ---------------- handoffs rpc_result handlers (#716) -------------- */

    /// Classified failure tail shared by the refresh steps —
    /// `apply_refresh_failed` (keeps the last good list like the TS
    /// outer `catch`) + inflight release.
    fn handoffs_refresh_failed(&mut self, machine: &str, code: &str, detail: &str) {
        let classified = handoffs::classify_handoff_error(code, detail);
        let detail = if classified.detail.is_empty() {
            None
        } else {
            Some(classified.detail)
        };
        self.handoffs
            .apply_refresh_failed(machine, classified.reason, detail);
        self.handoffs.end_refresh(machine);
    }

    /// Refresh step 1 result — `plugin_list` discovery: missing →
    /// `not_installed`, disabled → `disabled`, skew → `incompatible`,
    /// otherwise the capability probe fires (the TS `refreshHandoffs`
    /// gate chain; a transport/parse failure lands in the outer
    /// `catch` → `apply_refresh_failed`).
    fn handle_handoffs_list(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Handoffs(_))) {
            self.handoffs.end_refresh(&machine);
            return;
        }
        if !result.ok {
            let (code, detail, _fields) = Self::conversations_error_parts(&result);
            let _ = error_text;
            self.handoffs_refresh_failed(&machine, &code, &detail);
            return;
        }
        let entries = plugins::parse_plugin_list(result.result.as_ref());
        let Some(entries) = entries else {
            self.handoffs.apply_refresh_failed(
                &machine,
                handoffs::HandoffUnavailableReason::Error,
                Some("plugin_list returned an unrecognized document".to_string()),
            );
            self.handoffs.end_refresh(&machine);
            return;
        };
        let entry = entries
            .iter()
            .find(|e| e.plugin_id == handoffs::HANDOFF_PLUGIN_ID)
            .cloned();
        let Some(entry) = entry else {
            self.handoffs.apply_unavailable(
                &machine,
                handoffs::HandoffUnavailableReason::NotInstalled,
                None,
            );
            self.handoffs.end_refresh(&machine);
            return;
        };
        if !entry.enabled {
            self.handoffs.apply_unavailable(
                &machine,
                handoffs::HandoffUnavailableReason::Disabled,
                Some(entry.plugin_id.clone()),
            );
            self.handoffs.end_refresh(&machine);
            return;
        }
        let skew = herdr_bridge::plugins::plugin_herdr_skew(
            entry.min_herdr_version.as_deref(),
            self.machine_version(&machine).as_deref(),
        );
        if let Some(detail) = skew {
            self.handoffs.apply_unavailable(
                &machine,
                handoffs::HandoffUnavailableReason::Incompatible,
                Some(detail),
            );
            self.handoffs.end_refresh(&machine);
            return;
        }
        self.issue_handoffs_capability(&machine);
    }

    /// Refresh step 2 result — `capability`: `capabilityOk` (contract
    /// prefix + all three required commands) flips the machine to
    /// `ready` and fires `list --limit 500`; a contract miss is the
    /// hard `incompatible` early exit, a transport failure the outer
    /// `catch` (`apply_refresh_failed`). The refresh stays inflight
    /// until the list settles.
    fn handle_handoffs_capability(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if !matches!(self.dialog, Some(DialogState::Handoffs(_))) {
            self.handoffs.end_refresh(&machine);
            return;
        }
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            if let Some((contract, version)) = handoffs::capability_ok(&doc) {
                self.handoffs
                    .apply_ready_kept(&machine, contract.clone(), version.clone());
                self.issue_handoffs_registry(&machine, &contract, &version);
                return;
            }
            let detail = doc
                .get("contract")
                .and_then(Value::as_str)
                .map(str::to_string);
            self.handoffs.apply_unavailable(
                &machine,
                handoffs::HandoffUnavailableReason::Incompatible,
                detail,
            );
            self.handoffs.end_refresh(&machine);
            return;
        }
        let (code, detail, _fields) = Self::conversations_error_parts(&result);
        let _ = error_text;
        self.handoffs_refresh_failed(&machine, &code, &detail);
    }

    /// Refresh step 3 result — `list --limit 500`: success applies the
    /// parsed report; failure keeps the machine `ready` with
    /// `listError` set (`apply_list_error` — status/resume-info may
    /// still work). Either way the refresh settles.
    fn handle_handoffs_registry(
        &mut self,
        machine: String,
        contract: String,
        version: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let _ = error_text;
        if !matches!(self.dialog, Some(DialogState::Handoffs(_))) {
            self.handoffs.end_refresh(&machine);
            return;
        }
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            match handoffs::list_from_doc(&doc) {
                Some(report) => {
                    self.handoffs
                        .apply_list(&machine, contract, version, report);
                }
                None => {
                    let classified = handoffs::classify_handoff_error(
                        "plugin_bad_output",
                        "handoff plugin returned an unrecognized list document",
                    );
                    self.handoffs.apply_list_error(
                        &machine,
                        contract,
                        version,
                        handoffs::list_error_text(&classified),
                    );
                }
            }
        } else {
            let (code, detail, _fields) = Self::conversations_error_parts(&result);
            let classified = handoffs::classify_handoff_error(&code, &detail);
            self.handoffs.apply_list_error(
                &machine,
                contract,
                version,
                handoffs::list_error_text(&classified),
            );
        }
        self.handoffs.end_refresh(&machine);
    }

    /// Lazy `list --status` result — applies only while the issued
    /// filter signature is still current (the TS `cancelled` cleanup);
    /// failures render `errorText` (reason + detail + hint) like the
    /// TS `setFiltered` catch.
    fn handle_handoffs_filtered_list(
        &mut self,
        machine: String,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let stale = match &self.dialog {
            Some(DialogState::Handoffs(d)) => {
                d.machine != machine || d.issued_filter_key.as_deref() != Some(key.as_str())
            }
            _ => true,
        };
        if stale {
            return;
        }
        let Some(DialogState::Handoffs(d)) = &mut self.dialog else {
            return;
        };
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            match handoffs::list_from_doc(&doc) {
                Some(report) => {
                    d.apply_filtered_report(&key, report);
                }
                None => {
                    let classified = handoffs::classify_handoff_error(
                        "plugin_bad_output",
                        "handoff plugin returned an unrecognized list document",
                    );
                    d.apply_filtered_error(&key, handoffs::error_text(&classified, None));
                }
            }
        } else {
            let (code, detail, fields) = Self::conversations_error_parts(&result);
            let classified = handoffs::classify_handoff_error(&code, &detail);
            let hint = handoffs::error_hint(fields.as_ref());
            let text = handoffs::error_text(&classified, hint.as_deref());
            let _ = error_text;
            d.apply_filtered_error(&key, text);
        }
    }

    /// `status` result — the record-detail fetch; applies only while
    /// the detail key (machine + id + nonce) is still current so a
    /// post-mutation refetch never applies a stale report.
    fn handle_handoffs_status(
        &mut self,
        machine: String,
        key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let stale = match &self.dialog {
            Some(DialogState::Handoffs(d)) => {
                d.machine != machine || d.detail_key().as_deref() != Some(key.as_str())
            }
            _ => true,
        };
        if stale {
            return;
        }
        let Some(DialogState::Handoffs(d)) = &mut self.dialog else {
            return;
        };
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            match handoffs::status_from_doc(&doc) {
                Some(report) => {
                    d.apply_detail_report(&key, report);
                }
                None => {
                    let classified = handoffs::classify_handoff_error(
                        "plugin_bad_output",
                        "handoff plugin returned an unrecognized status document",
                    );
                    d.apply_detail_error(&key, handoffs::error_text(&classified, None));
                }
            }
        } else {
            let (code, detail, fields) = Self::conversations_error_parts(&result);
            let classified = handoffs::classify_handoff_error(&code, &detail);
            let hint = handoffs::error_hint(fields.as_ref());
            let text = handoffs::error_text(&classified, hint.as_deref());
            let _ = error_text;
            d.apply_detail_error(&key, text);
        }
    }

    /// `resume-info` result — applies while the dialog is still open
    /// on the same machine (the section resets on machine change like
    /// the TS `[machine]` effect).
    fn handle_handoffs_resume_info(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let live = matches!(
            &self.dialog,
            Some(DialogState::Handoffs(d)) if d.machine == machine
        );
        if !live {
            return;
        }
        let Some(DialogState::Handoffs(d)) = &mut self.dialog else {
            return;
        };
        if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            match handoffs::resume_info_from_doc(&doc) {
                Some(report) => d.apply_resume_report(report),
                None => {
                    let classified = handoffs::classify_handoff_error(
                        "plugin_bad_output",
                        "handoff plugin returned an unrecognized resume-info document",
                    );
                    d.apply_resume_error(handoffs::error_text(&classified, None));
                }
            }
        } else {
            let (code, detail, fields) = Self::conversations_error_parts(&result);
            let classified = handoffs::classify_handoff_error(&code, &detail);
            let hint = handoffs::error_hint(fields.as_ref());
            d.apply_resume_error(handoffs::error_text(&classified, hint.as_deref()));
            let _ = error_text;
        }
    }

    /// Surface `handoffCapability` probe result — caches the parsed
    /// document (or the boundary failure) in the store's TTL cache and
    /// mirrors it into the dialog's probe state; the inflight slot is
    /// released on every settle path.
    fn handle_handoffs_probe(
        &mut self,
        machine: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let now = self.handoffs_now_ms();
        let cap = if result.ok {
            let doc = result.result.clone().unwrap_or(Value::Null);
            handoffs::capability_from_doc(&doc)
        } else {
            let _ = error_text;
            None
        };
        self.handoffs.cache_capability(&machine, cap.clone(), now);
        self.handoffs.end_capability_probe(&machine);
        if let Some(DialogState::Handoffs(d)) = &mut self.dialog {
            if d.machine == machine {
                d.capability = match cap {
                    Some(cap) => handoffs::HandoffCapabilityProbe::Ready(cap),
                    None => handoffs::HandoffCapabilityProbe::Failed,
                };
            }
        }
    }

    /// `execute`/`delegate`/`merge-back` result — applies only while
    /// the mutation form is still busy (one outstanding submit per
    /// form; a stale/duplicate response drops). Success stores the
    /// parsed `HandoffMutationResult`, runs `onMutated` (`detailNonce`
    /// bump + store refresh) and clears busy; failure stores the
    /// `errorText` phrasing (reason + detail + hint).
    fn handle_handoffs_mutation(
        &mut self,
        machine: String,
        command: String,
        _key: String,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let mut mutated = false;
        {
            let Some(DialogState::Handoffs(d)) = &mut self.dialog else {
                return;
            };
            if d.machine != machine {
                return;
            }
            let Some(m) = &mut d.mutation else {
                return;
            };
            if !m.busy {
                return;
            }
            m.busy = false;
            if result.ok {
                let doc = result.result.clone().unwrap_or(Value::Null);
                match handoffs::mutation_from_doc(&doc, &command) {
                    Some(mres) => {
                        m.result = Some(mres);
                        m.error = None;
                        mutated = true;
                    }
                    None => {
                        let classified = handoffs::classify_handoff_error(
                            "plugin_bad_output",
                            &format!(
                                "handoff plugin returned an unrecognized {command} document"
                            ),
                        );
                        m.error = Some(handoffs::error_text(&classified, None));
                    }
                }
            } else {
                let (code, detail, fields) = Self::conversations_error_parts(&result);
                let classified = handoffs::classify_handoff_error(&code, &detail);
                let hint = handoffs::error_hint(fields.as_ref());
                m.error = Some(handoffs::error_text(&classified, hint.as_deref()));
                let _ = error_text;
            }
            if mutated {
                // `onMutated` — the detail nonce bump makes the open
                // `status` fetch refetch the post-mutation record on
                // the next sync; the list refresh runs below.
                d.detail_nonce += 1;
            }
        }
        if mutated {
            self.issue_handoffs_refresh(&machine);
        }
    }

    /// `useGitMutation` result for the sync/forge slots — per-slot
    /// feedback plus the `onChanged` refetch set: status+files after
    /// every success, the remote list after fetch/push
    /// (`afterRemoteOp`), and the `pr` read set after create.
    /// `gh_missing`/`gh_error` keep their kind through
    /// `classify_git_error` (`classifyForgeError` parity).
    fn handle_git_sync_mutation(
        &mut self,
        slot: GitSyncSlot,
        command: &str,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        /// Post-success refetch plan — resolved under the dialog
        /// borrow, issued after it ends.
        enum After {
            /// `onChanged` only — status + files.
            StatusFiles,
            /// `afterRemoteOp` — status + files + the remote list.
            RemoteOp,
            /// Forge `afterMutation` — status + files + pr reads.
            PrCreate { selected: Option<f64> },
        }
        let mut after = After::StatusFiles;
        if let Some(DialogState::Git(d)) = &mut self.dialog {
            // Hoisted so the notice closures below capture Copy values,
            // not `d` (which `feedback` already borrows mutably).
            let switch_after = d.sync.switch_after_create;
            let selected_pr = d.pr.selected;
            let feedback = match slot {
                GitSyncSlot::BranchCreate => &mut d.sync.create_mut,
                GitSyncSlot::BranchSwitch => &mut d.sync.switch_mut,
                GitSyncSlot::Upstream => &mut d.sync.upstream_mut,
                GitSyncSlot::Fetch => &mut d.sync.fetch_mut,
                GitSyncSlot::Push => &mut d.sync.push_mut,
                GitSyncSlot::PrCreate => &mut d.pr.create_mut,
            };
            feedback.busy = false;
            if result.ok {
                let doc = result.result.as_ref();
                // Malformed mutation docs reject like the TS
                // `baseOrThrow`/`prBadOutput` path — never a fake
                // success notice.
                let notice = match (slot, command) {
                    (GitSyncSlot::BranchCreate, "branch") => doc
                        .and_then(|v| git::git_branch_from_doc(v, "create"))
                        .map(|r| {
                            if switch_after {
                                format!("created {} (switched)", r.name)
                            } else {
                                format!("created {}", r.name)
                            }
                        }),
                    (GitSyncSlot::BranchSwitch, "branch") => doc
                        .and_then(|v| git::git_branch_from_doc(v, "switch"))
                        .map(|r| format!("switched to {}", r.name)),
                    (GitSyncSlot::Upstream, "upstream") => doc
                        .and_then(git::git_upstream_from_doc)
                        .map(|r| format!("upstream set to {}", r.upstream)),
                    (GitSyncSlot::Fetch, "fetch") => doc
                        .and_then(git::git_fetch_from_doc)
                        .map(|_| "fetch completed".to_string()),
                    (GitSyncSlot::Push, "push") => doc
                        .and_then(git::git_push_from_doc)
                        .map(|_| "push completed".to_string()),
                    (GitSyncSlot::PrCreate, "pr") => doc
                        .and_then(git::git_pr_create_from_doc)
                        .map(|r| match r.number {
                            Some(n) => format!("created #{n} {}", r.url),
                            None => format!("created {}", r.url),
                        }),
                    _ => None,
                };
                match notice {
                    Some(notice) => {
                        feedback.notice = Some(notice);
                        feedback.error = None;
                        // Success side-effects on the form: the TS clears
                        // the submitted fields.
                        match slot {
                            GitSyncSlot::BranchCreate => d.sync.create_name.clear(),
                            GitSyncSlot::BranchSwitch => d.sync.switch_name.clear(),
                            GitSyncSlot::Upstream => d.sync.upstream_ref.clear(),
                            GitSyncSlot::PrCreate => {
                                d.pr.create_title.clear();
                                d.pr.create_body.clear();
                                d.pr.create_base.clear();
                                d.pr.create_head.clear();
                                d.pr.create_draft = false;
                            }
                            _ => {}
                        }
                        after = match slot {
                            GitSyncSlot::Fetch | GitSyncSlot::Push => After::RemoteOp,
                            GitSyncSlot::PrCreate => After::PrCreate {
                                selected: selected_pr,
                            },
                            _ => After::StatusFiles,
                        };
                    }
                    None => {
                        let classified = git::classify_git_error(
                            "plugin_bad_output",
                            "git plugin returned an unrecognized mutation document",
                        );
                        feedback.error = Some(git::git_error_text(&classified));
                    }
                }
            } else {
                let classified = git::classify_git_error(
                    result.error_code().unwrap_or("git_error"),
                    &error_text,
                );
                feedback.error = Some(git::git_error_text(&classified));
            }
        }
        let (machine, pane_id, files, can_remote, can_pr, pr_repo, pr_filter, pr_head) = {
            let Some(DialogState::Git(d)) = &self.dialog else {
                return;
            };
            (
                d.machine.clone(),
                d.pane_id.clone(),
                d.supports("files") == Some(true),
                d.supports("remote") == Some(true),
                d.supports("pr") == Some(true),
                d.pr.repo.clone(),
                d.pr.list_filter,
                d.pr.head_filter.clone(),
            )
        };
        self.issue_git_status(&machine, &pane_id);
        if files {
            self.issue_git_files(&machine, &pane_id);
        }
        match after {
            After::StatusFiles => {}
            After::RemoteOp => {
                // `afterRemoteOp` reloads the list when `canList`.
                if can_remote {
                    self.issue_git_remote(&machine, &pane_id);
                }
            }
            After::PrCreate { selected } => {
                if can_pr {
                    self.issue_git_pr_status(&machine, &pane_id, &pr_repo);
                    self.issue_git_pr_list(&machine, &pane_id, pr_filter, &pr_head, &pr_repo);
                    if let Some(number) = selected {
                        self.issue_git_pr_view(&machine, &pane_id, number, &pr_repo);
                    }
                }
            }
        }
    }

    /// `pane.send_text` stage failure — the send_keys stage never
    /// fires (the TS await chain rejects first).
    fn message_stage_failed(&mut self, message: String) {
        if let Some(DialogState::PaneMessage(d)) = &mut self.dialog {
            d.sending = false;
            d.pending_stage = None;
            d.error = Some(message);
        }
    }

    /// One transcript page landed — accumulate, page again while
    /// `has_more` (bounded by `TRANSCRIPT_MAX_PAGES`), then run the
    /// `readTranscript` finish path: bound check → candidates →
    /// optional `agent.read` fallback.
    fn handle_copy_transcript_page(
        &mut self,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        let Some(DialogState::PaneCopy(d)) = &mut self.dialog else {
            return;
        };
        let pane_id = d.pane_id.clone();
        let machine = d.machine.clone();
        let is_agent = d.is_agent;
        let Some(load) = d.transcript.as_mut() else {
            return;
        };
        if !result.ok {
            load.finished = true;
            d.pending = false;
            d.notes.push(format!("transcript unavailable: {error_text}"));
            return;
        }
        let Some(page) = result
            .result
            .as_ref()
            .and_then(report_copy::history_page_from_doc)
        else {
            load.finished = true;
            d.pending = false;
            d.notes
                .push("transcript unavailable: unrecognized history document".to_string());
            return;
        };
        load.events.extend(page.events);
        if page.session.is_some() {
            load.session = page.session.clone();
        }
        load.cursor = page.next_cursor.clone();
        load.pages += 1;
        let more = page.has_more && page.next_cursor.is_some()
            && load.pages < report_copy::TRANSCRIPT_MAX_PAGES;
        if more {
            let cursor = page.next_cursor.clone();
            self.issue_copy_transcript_page(&machine, &pane_id, cursor);
            return;
        }
        // Finish — `readTranscript`'s post-loop verdicts.
        load.finished = true;
        if let Some(session) = &load.session {
            if !session.bound_to_pane(&pane_id) {
                d.pending = false;
                d.notes.push(format!(
                    "indexed session {} is not bound to this pane — transcript candidates withheld",
                    session.key
                ));
                self.maybe_copy_agent_read_fallback(&machine, &pane_id, is_agent);
                return;
            }
        }
        match report_copy::build_transcript_candidates(&load.events, load.session.as_ref()) {
            report_copy::TranscriptCandidateResult::Unavailable { reason } => {
                d.pending = false;
                d.notes.push(reason);
                self.maybe_copy_agent_read_fallback(&machine, &pane_id, is_agent);
            }
            report_copy::TranscriptCandidateResult::Ok { candidates } => {
                let has_scroll = {
                    let scroll = report_copy::build_scrollback_candidates(
                        &d.scrollback,
                        (&d.start_pattern, &d.end_pattern),
                    );
                    !scroll.candidates.is_empty()
                };
                if candidates.is_empty() && !has_scroll && is_agent {
                    // Defer pending until agent.read resolves.
                    self.issue_copy_agent_read(&machine, &pane_id);
                    return;
                }
                d.candidates = candidates;
                d.pending = false;
                if let Some(first) = d.candidates.first() {
                    d.selected_id = Some(first.id.clone());
                }
            }
        }
    }

    /// `agent.read` fallback gate — only agent panes with zero
    /// transcript+scrollback candidates (the TS `candidates.length ===
    /// 0 && isAgentPane` check).
    fn maybe_copy_agent_read_fallback(&mut self, machine: &str, pane_id: &str, is_agent: bool) {
        if !is_agent {
            return;
        }
        let needs = match &self.dialog {
            Some(DialogState::PaneCopy(d)) => {
                d.candidates.is_empty()
                    && report_copy::build_scrollback_candidates(
                        &d.scrollback,
                        (&d.start_pattern, &d.end_pattern),
                    )
                    .candidates
                    .is_empty()
            }
            _ => false,
        };
        if needs {
            self.issue_copy_agent_read(machine, pane_id);
        }
    }

    fn issue_copy_agent_read(&mut self, machine: &str, pane_id: &str) {
        self.dialog_rpc(
            machine,
            "agent.read",
            serde_json::json!({
                "target": pane_id,
                "lines": report_copy::AGENT_READ_LINES,
                "format": "text",
                "strip_ansi": true,
            }),
            DialogRequest::CopyAgentRead,
        );
    }

    fn handle_copy_agent_read(
        &mut self,
        result: crate::bridge_host::RpcResultFrame,
        error_text: String,
    ) {
        if let Some(DialogState::PaneCopy(d)) = &mut self.dialog {
            d.pending = false;
            if result.ok {
                if let Some(read) = result.result.as_ref().and_then(|v| v.get("read")) {
                    if let Some(text) = read.get("text").and_then(|t| t.as_str()) {
                        if !text.trim().is_empty() {
                            let truncated =
                                read.get("truncated").and_then(|t| t.as_bool()) == Some(true);
                            let candidate = report_copy::build_agent_read_candidate(
                                text,
                                report_copy::AGENT_READ_LINES,
                                truncated,
                            );
                            d.selected_id = Some(candidate.id.clone());
                            d.candidates = vec![candidate];
                            return;
                        }
                    }
                }
            } else {
                d.notes.push(format!("agent.read failed: {error_text}"));
            }
        }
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
        // Search field owns keystrokes while active (click or `/` —
        // the TS SidebarInput focus analogue, issue #753): printable
        // chars extend the query, Backspace pops, Escape clears the
        // query and releases the field (a second Escape then closes
        // the modal like the TS dialog).
        if self.settings_search_active {
            match ks.key.as_str() {
                "escape" => {
                    self.settings_query.clear();
                    self.settings_search_active = false;
                }
                "backspace" => {
                    self.settings_query.pop();
                }
                _ => {
                    if let Some(c) = &ks.key_char {
                        if !ks.modifiers.control && !ks.modifiers.platform {
                            self.settings_query.push_str(c);
                        }
                    }
                }
            }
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
        // `/` focuses the settings search (TS global keydown →
        // `searchRef.current?.focus()` with preventDefault, so the
        // slash itself is not inserted — issue #753).
        if ks.key == "/"
            && !ks.modifiers.control
            && !ks.modifiers.platform
            && !ks.modifiers.alt
        {
            self.settings_search_active = true;
        }
        cx.notify();
    }

    /// Text fields of the open dialog in Tab order — the GPUI host
    /// routes all keystrokes through the dialog, so multi-input
    /// dialogs (machine add, worktree create, copy patterns) cycle a
    /// field index the way DOM focus moves between `<Input>`s in TS.
    fn dialog_field_count(&self) -> usize {
        match &self.dialog {
            Some(DialogState::Rename { .. }) => 1,
            Some(DialogState::Machine(d)) => match d.mode {
                MachineDialogMode::Add => 3,
                MachineDialogMode::Rename => 1,
                MachineDialogMode::Remove => 0,
            },
            Some(DialogState::PaneMessage(_)) => 1,
            Some(DialogState::PaneCopy(_)) => 2,
            // The search box is the surface's only text field (the TS
            // `SearchPanel` input); Enter submits like the form.
            Some(DialogState::Conversations(_)) => 1,
            // Filter bar fields in render order: provider, from, to.
            Some(DialogState::Usage(_)) => 3,
            // The surface itself has no text fields; the open mutation
            // form contributes its conditional inputs.
            Some(DialogState::Handoffs(d)) => handoffs_mutation_field_count(d),
            Some(DialogState::Worktrees(d)) => {
                if d.confirm_remove.is_some() {
                    0
                } else {
                    3
                }
            }
            Some(DialogState::Git(d)) => match d.section {
                // Field order mirrors the section renderers:
                // compare base/head; sync create/switch/upstream/
                // fetch-remote/push-remote/refspec; pr repo/head then
                // the create form (title/body/base/head) when open.
                GitSection::Commit => 1,
                GitSection::Compare => 2,
                GitSection::Sync => 6,
                GitSection::Prs => {
                    if d.pr.show_create {
                        6
                    } else {
                        2
                    }
                }
                _ => 0,
            },
            _ => 0,
        }
    }

    /// Mutable access to field `idx` of the open dialog.
    fn dialog_field_text(&mut self, idx: usize) -> Option<&mut String> {
        match &mut self.dialog {
            Some(DialogState::Rename { value, .. }) if idx == 0 => Some(value),
            Some(DialogState::Machine(d)) => match d.mode {
                MachineDialogMode::Add => match idx {
                    0 => Some(&mut d.label),
                    1 => Some(&mut d.target),
                    2 => Some(&mut d.session),
                    _ => None,
                },
                MachineDialogMode::Rename if idx == 0 => Some(&mut d.label),
                _ => None,
            },
            Some(DialogState::PaneMessage(d)) if idx == 0 => Some(&mut d.text),
            Some(DialogState::Conversations(d)) if idx == 0 => Some(&mut d.search.query),
            Some(DialogState::Usage(d)) => match idx {
                0 => Some(&mut d.provider),
                1 => Some(&mut d.from),
                2 => Some(&mut d.to),
                _ => None,
            },
            Some(DialogState::Handoffs(d)) => handoffs_mutation_field_slot(d, idx),
            Some(DialogState::PaneCopy(d)) => match idx {
                0 => Some(&mut d.start_pattern),
                1 => Some(&mut d.end_pattern),
                _ => None,
            },
            Some(DialogState::Worktrees(d)) if d.confirm_remove.is_none() => match idx {
                0 => Some(&mut d.branch),
                1 => Some(&mut d.base),
                2 => Some(&mut d.label),
                _ => None,
            },
            Some(DialogState::Git(d)) => match d.section {
                GitSection::Commit if idx == 0 => Some(&mut d.message),
                GitSection::Compare => match idx {
                    0 => Some(&mut d.compare.base),
                    1 => Some(&mut d.compare.head),
                    _ => None,
                },
                GitSection::Sync => match idx {
                    0 => Some(&mut d.sync.create_name),
                    1 => Some(&mut d.sync.switch_name),
                    2 => Some(&mut d.sync.upstream_ref),
                    3 => Some(&mut d.sync.fetch_remote),
                    4 => Some(&mut d.sync.push_remote),
                    5 => Some(&mut d.sync.refspec),
                    _ => None,
                },
                GitSection::Prs => match idx {
                    0 => Some(&mut d.pr.repo),
                    1 => Some(&mut d.pr.head_filter),
                    2 if d.pr.show_create => Some(&mut d.pr.create_title),
                    3 if d.pr.show_create => Some(&mut d.pr.create_body),
                    4 if d.pr.show_create => Some(&mut d.pr.create_base),
                    5 if d.pr.show_create => Some(&mut d.pr.create_head),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    /// Apply `f` to the active field, then run the dialog's
    /// post-edit hook — copy patterns persist immediately like the
    /// TS `persistPatterns` (`setTerminalSettings` on every edit).
    fn dialog_edit(&mut self, f: impl FnOnce(&mut String), cx: &mut Context<Self>) {
        let count = self.dialog_field_count();
        if count == 0 {
            return;
        }
        let idx = self.dialog_field.min(count - 1);
        let is_copy = matches!(self.dialog, Some(DialogState::PaneCopy(_)));
        if let Some(field) = self.dialog_field_text(idx) {
            f(field);
        }
        // Usage filter edits arm the 400 ms section-refetch debounce
        // (`useDebouncedOptions`).
        if matches!(self.dialog, Some(DialogState::Usage(_))) {
            let now = self.usage_now_ms();
            if let Some(DialogState::Usage(d)) = &mut self.dialog {
                d.note_filters_changed(now);
            }
        }
        if is_copy {
            // Mirror the edited patterns into settings + persistence.
            if let Some(DialogState::PaneCopy(d)) = &self.dialog {
                let mut t = self.settings.terminal.clone();
                t.copy_start_pattern = d.start_pattern.clone();
                t.copy_end_pattern = d.end_pattern.clone();
                self.settings.set_terminal(t);
            }
            self.persist_save();
        }
        cx.notify();
    }

    /// Dialog keys — Esc cancels (blocked while a machine frame is in
    /// flight), Tab cycles fields, Enter submits (⌘/Ctrl+Enter for the
    /// multiline message/commit fields; plain Enter inserts a newline
    /// there, matching the TS textarea), text edits the active field.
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
        let blocked = self.dialog.as_ref().map(DialogState::close_blocked).unwrap_or(false);
        match ks.key.as_str() {
            "escape" => {
                if !blocked {
                    self.cancel_dialog(window, cx);
                }
            }
            "tab" => {
                let count = self.dialog_field_count();
                if count > 1 {
                    self.dialog_field = (self.dialog_field + 1) % count;
                    cx.notify();
                }
            }
            "enter" => {
                // Multiline fields submit on ⌘/Ctrl+Enter only; plain
                // Enter is a newline (PaneMessageDialog.tsx textarea,
                // the git commit message, the PR body field). Every
                // other git section field is single-line — plain Enter
                // confirms like a native input.
                let needs_chord = match &self.dialog {
                    Some(DialogState::PaneMessage(_)) => true,
                    Some(DialogState::Git(d)) => match d.section {
                        GitSection::Commit => true,
                        GitSection::Prs => d.pr.show_create && self.dialog_field == 3,
                        _ => false,
                    },
                    _ => false,
                };
                let submit = !needs_chord || ks.modifiers.platform || ks.modifiers.control;
                if submit {
                    self.confirm_dialog(window, cx);
                } else {
                    self.dialog_edit(|f| f.push('\n'), cx);
                }
            }
            "backspace" => self.dialog_edit(|f| {
                f.pop();
            }, cx),
            _ => {
                if let Some(c) = &ks.key_char {
                    if !ks.modifiers.control && !ks.modifiers.platform {
                        let c = c.clone();
                        self.dialog_edit(move |f| f.push_str(&c), cx);
                    }
                }
            }
        }
    }
}

/* ------------------------------- helpers ------------------------------- */

/// `clampSidebarWidth` + the `AppShell.tsx` resizable bounds (issue
/// #749): floor 13rem; ceiling leaves ≥`MAIN_CONTENT_MIN_WIDTH` for
/// the main content and never drops below the floor itself.
fn clamp_sidebar_width(width: f32, window: &Window) -> f32 {
    let viewport = f32::from(window.viewport_size().width);
    let max = (viewport - MAIN_CONTENT_MIN_WIDTH).max(SIDEBAR_MIN_WIDTH);
    width.clamp(SIDEBAR_MIN_WIDTH, max)
}

/// Shared `on_drag` ghost constructor (issue #749): the chip renders
/// in the effective palette (appearance override included). Drag-start
/// bookkeeping — session anchors, hover resets — already ran in the
/// caller's own `update`, so this only builds the entity.
fn make_drag_ghost(
    view: &gpui::WeakEntity<AppView>,
    window: &Window,
    cx: &mut App,
) -> Entity<DragGhost> {
    match view.update(cx, |view, cx| {
        drag::ghost_entity(palette_for(window.appearance(), view.appearance), cx)
    }) {
        Ok(entity) => entity,
        // View already released — the drag is ending anyway; a
        // neutral ghost is fine for the remainder of the gesture.
        Err(_) => drag::ghost_entity(tokens::dark(), cx),
    }
}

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

/// `pane.link.resolve` result payload → surface regions (issue #751) —
/// tolerant like the codec boundary: a missing/misshapen `regions`
/// array resolves to "no link" rather than an error.
fn parse_link_regions(payload: &Value) -> Vec<LinkRegion> {
    payload
        .get("regions")
        .and_then(Value::as_array)
        .map(|rs| {
            rs.iter()
                .filter_map(|r| {
                    Some(LinkRegion {
                        row: r.get("row")?.as_i64()?,
                        start_col: r.get("start_col")?.as_i64()?,
                        end_col: r.get("end_col")?.as_i64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The palette inputs [`surface_colors`] reads — memo key for
/// [`AppView::sync_terminal_colors`] so an unchanged theme skips the
/// per-render `SurfaceColors` string rebuild (issue #741). `Hsla` is
/// `Copy` + `PartialEq`, so the key compares without allocating.
#[derive(Clone, Copy, PartialEq)]
struct TerminalColorKey {
    foreground: Hsla,
    background: Hsla,
    cursor: Hsla,
    ansi: [Hsla; 16],
}

impl TerminalColorKey {
    fn of(p: &Palette) -> Self {
        Self {
            foreground: p.terminal_foreground,
            background: p.terminal_background,
            cursor: p.terminal_cursor,
            ansi: p.terminal_ansi,
        }
    }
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

/* ----------------- handoffs mutation form fields (#716) ----------------- */

/// `remoteSupported` for the open mutation form — execute only AND the
/// capability's `execution` advertises `remote`.
fn handoffs_mutation_remote_ok(d: &handoffs::HandoffDialog) -> bool {
    d.mutation
        .as_ref()
        .is_some_and(|m| m.remote_supported(d.capability_execution()))
}

/// Text-field count of the open mutation form — mirrors the TS
/// conditional render order exactly so Tab walks fields in render
/// order (`showsExecuteFlags` block → remote → task/link-note →
/// merge-back wait).
fn handoffs_mutation_field_count(d: &handoffs::HandoffDialog) -> usize {
    let Some(m) = &d.mutation else {
        return 0;
    };
    let remote_ok = m.remote_supported(d.capability_execution());
    let mut n = 0usize;
    if m.shows_execute_flags() {
        n += match m.target_mode {
            handoffs::HandoffTargetMode::Pane
            | handoffs::HandoffTargetMode::Workspace => 1,
            handoffs::HandoffTargetMode::Worktree => 2,
            handoffs::HandoffTargetMode::Auto | handoffs::HandoffTargetMode::NewWorkspace => 0,
        };
        n += 3; // provider, model, wait_ms
    }
    if remote_ok {
        n += 1;
    }
    if m.is_delegate() || m.action == handoffs::HandoffMutationAction::MergeBack {
        n += 2; // task, link_note
    }
    if m.action == handoffs::HandoffMutationAction::MergeBack {
        n += 1; // wait_ms
    }
    n
}

/// Field `idx` of the open mutation form in render order — the
/// `dialog_field_text` arm. `None` when the form is closed or `idx`
/// is out of range.
fn handoffs_mutation_field_slot<'a>(
    d: &'a mut handoffs::HandoffDialog,
    idx: usize,
) -> Option<&'a mut String> {
    let remote_ok = handoffs_mutation_remote_ok(d);
    let m = d.mutation.as_mut()?;
    let mut i = 0usize;
    macro_rules! slot {
        ($field:expr) => {{
            if i == idx {
                return Some(&mut $field);
            }
            i += 1;
        }};
    }
    if m.shows_execute_flags() {
        match m.target_mode {
            handoffs::HandoffTargetMode::Pane => slot!(m.pane_id),
            handoffs::HandoffTargetMode::Workspace => slot!(m.workspace_id),
            handoffs::HandoffTargetMode::Worktree => {
                slot!(m.worktree_branch);
                slot!(m.worktree_base);
            }
            _ => {}
        }
        slot!(m.provider);
        slot!(m.model);
        slot!(m.wait_ms);
    }
    if remote_ok {
        slot!(m.remote);
    }
    if m.is_delegate() || m.action == handoffs::HandoffMutationAction::MergeBack {
        slot!(m.task);
        slot!(m.link_note);
    }
    if m.action == handoffs::HandoffMutationAction::MergeBack {
        slot!(m.wait_ms);
    }
    let _ = i;
    None
}

/* -------------------------------- render -------------------------------- */

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Issue #609: first rendered frame = operable shell (the bridge
        // may still be connecting; the UI is interactive regardless).
        // Live hosts only — fixture mounts stay silent.
        if !self.first_frame_marked {
            self.first_frame_marked = true;
            if matches!(self.data, DataSource::Live(_)) {
                startup::mark("view.firstFrame");
            }
        }
        // Forensics frame probe (issue #715): measures notify→render
        // latency for bridge-driven repaints (`frame_due` → `frame_stall`).
        self.forensics.lock().unwrap().note_render();
        self.ensure_appearance_observer(window, cx);
        self.ensure_root_focus(window);
        let p = palette_for(window.appearance(), self.appearance);
        // Mount/detach/subscribe pane terminals against the current
        // canvas before any element borrows `self.terminals`.
        self.sync_terminals(&p, cx);
        // BEL → bell-dot drain (issue #752): poll-driven for live
        // hosts; this per-render pass covers fixture mounts and
        // test-driven surface writes that bypass `poll_bridge`.
        self.sync_terminal_bells();
        // Notice auto-dismiss for mounts without a poll loop
        // (fixtures/tests): expire on the render cadence too.
        self.notice_store.expire(Instant::now());
        // Plugin panel probe sync (issue #668) — issues `plugin_list`
        // when the shown machine has no result yet; no-op otherwise.
        self.sync_plugins();
        // Conversations surface refresh sync (issue #716) — the open
        // dialog's machine refreshes on the store's 15 s throttle.
        self.sync_conversations();
        // Usage surface refresh + debounced section sync (issue #716).
        self.sync_usage();
        // Handoffs surface refresh + lazy fetch sync (issue #716).
        self.sync_handoffs();
        // Deferred `focusPaneTerminal` — palette `refocusPane` rows and
        // go-to jumps land here once the focused pane's terminal is
        // mounted (issue #657).
        self.maybe_refocus_pane_terminal(window, cx);
        // Drag & drop session bookkeeping (issue #749): gpui clears
        // `active_drag` on mouse-up and repaints, so the first render
        // that observes no active drag is the drag-end boundary —
        // commit+persist the sidebar width (`useResizeDrag`
        // `finish(commit)`) and drop stale insertion indicators.
        if !cx.has_active_drag() {
            if self.sidebar_resize.take().is_some() {
                self.persist_save();
            }
            self.tab_drag_hover = None;
            self.workspace_drag_hover = None;
        }
        // Issue #684: when the focused element unmounts (pane/tab close,
        // workspace switch) gpui drops window focus to `None` and every
        // keystroke dead-ends until something claims a handle. The TS
        // client listens on `window`, so chords always arrive — restore
        // the top-level target the same way `ensure_root_focus` does.
        if window.focused(cx).is_none() {
            self.refocus_top(window);
        }
        // Borrow, don't clone: the model carries every sidebar row and
        // canvas pane — cloning it per render was O(model) garbage on
        // every repaint, including the 20 Hz attach-stream cadence
        // (issue #688). All `render_*` helpers take `&self`, so the
        // shared borrow is sufficient.
        let model = &self.model;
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
            root = root.child(self.render_sidebar(&p, model, multi_machine, window, cx));
            root = root.child(self.render_sidebar_rail(&p, window, cx));
        }
        root = root.child(self.render_main(&p, model, cx));
        // Docked plugin panel (issue #668) — a right-hand column like
        // the TS ChatRightPanel, not a modal: terminal input and
        // scroll stay live while it is open.
        if self.plugin_panel_open {
            root = root.child(self.render_plugin_panel(&p, cx));
        }
        // Hover/detail cards (issue #754) — non-interactive floating
        // panels above the shell, below toasts and every modal
        // overlay (the scrim hides them while a modal is open).
        if self.hover_card.is_some() {
            if let Some(card) = self.render_hover_card(&p, window) {
                root = root.child(card);
            }
        }
        // Notice toasts (issue #752) — above the shell, below the
        // modal overlays (palette/settings/goto/dialog own the top
        // z-band while open).
        if !self.notice_store.is_empty() {
            root = root.child(self.render_notices(&p, cx));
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
        // Context menu paints above everything — it is the topmost
        // surface while open (issue #748).
        if self.context_menu.is_some() {
            root = root.child(self.render_context_menu(&p, cx));
        }
        // perf-gpui input→paint probe (issue #791): a 1 px inert canvas
        // whose paint phase re-registers window input listeners each
        // frame — events land in `Forensics::pending_inputs` and the
        // next `note_render` flushes their latencies (the Electron
        // `pendingInputs` → next-rAF analogue).
        let input_probe = self.forensics.clone();
        root = root.child(
            gpui::canvas(
                |_, _, _| {},
                move |_, _, window, _cx| {
                    let f = input_probe.clone();
                    window.on_key_event::<KeyDownEvent>(move |_, _, _, _| {
                        f.lock().unwrap().note_input();
                    });
                    let f = input_probe.clone();
                    window.on_mouse_event::<MouseDownEvent>(move |_, _, _, _| {
                        f.lock().unwrap().note_input();
                    });
                    let f = input_probe.clone();
                    window.on_mouse_event::<ScrollWheelEvent>(move |_, _, _, _| {
                        f.lock().unwrap().note_input();
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .w(px(1.))
            .h(px(1.)),
        );
        root
    }

}

impl AppView {
    /// Arm the deferred pane-terminal focus handoff (issues #435/#657
    /// mechanics — the GPUI `requestFocusHandoff`/`focusPaneTerminal`
    /// analogue). `await_snapshot` waits for a pushed snapshot newer
    /// than the current one so the focus RPC's result lands first;
    /// `false` resolves against the current snapshot, for re-selecting
    /// a target herdr already focuses (no state change → no new
    /// snapshot → the wait would never end).
    fn arm_refocus(&mut self, await_snapshot: bool) {
        self.pending_refocus = true;
        self.armed_snapshot_seq = self.snapshot_seq;
        self.refocus_await_snapshot = await_snapshot;
    }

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
        // Never pull focus out of an open overlay: the deferred
        // `focusPaneTerminal` retries on every render, so a snapshot
        // landing while the palette/dialog/settings is up would move
        // keystrokes to the terminal mid-typing (issue #684 — the
        // palette's Enter then reaches the pty and the row never runs).
        // The flag stays armed; the pass resolves on a later render.
        if self.palette_open
            || self.goto_open
            || self.settings_open
            || self.dialog.is_some()
            || self.context_menu.is_some()
        {
            return;
        }
        // Live bridge only: hold until a snapshot newer than the one
        // current at arm time lands. The pre-RPC canvas still marks the
        // pre-mutation focused pane — for `pane.close`/`tab.close` that
        // is the pane being destroyed, so focusing its terminal lets
        // the unmount drop window focus to `None` and every chord
        // dead-ends (issue #684). Fixture mounts have no snapshot
        // stream; the gate is live-only.
        // `refocus_await_snapshot == false` arms (issue #435: re-selecting
        // the already-focused target) resolve against the current
        // snapshot — herdr pushes nothing for a no-op focus change.
        if matches!(self.data, DataSource::Live(_))
            && self.refocus_await_snapshot
            && self.snapshot_seq == self.armed_snapshot_seq
        {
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut sidebar = div()
            // `clampSidebarWidth` parity — the stored width is
            // floor-clamped at load and re-clamped here against the
            // live viewport (`maxWidth = viewport - 40rem`).
            .w(px(clamp_sidebar_width(self.sidebar_width, window)))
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

        // Agents shelf dock (issues #211/#418, the `renderAgentShelfDock`
        // port): pinned below the workspace scroll region so shelf
        // headers never scroll away. Each shelf's toggle/count header
        // sits outside its row list's own scroll container — scrolling
        // Working rows cannot carry the Working toggle off — and the
        // expanded lists share the dock's max-height like the TS
        // `max-h-[45%]` dock. Collapsed shelves keep only the
        // route-selected row; capped shelves disclose 4/10 initially
        // and page by 4/25 (Working 4/4 per #418, others the T3
        // settled-tail sizes; Attention is uncapped).
        if !model.agents.is_empty() {
            sidebar = sidebar.child(self.render_agents_dock(p, model, multi_machine, cx));
        }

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
        // Memory-watchdog degraded status (issue #713): the breach
        // latch surfaces here instead of being computed and discarded.
        if self.memory_degraded {
            let deferred = self.memory_reload_deferred;
            footer = footer.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.warning)
                    .child(if deferred > 0 {
                        format!(
                            "memory pressure — degraded (surface reload deferred ×{deferred})"
                        )
                    } else {
                        "memory pressure — degraded".to_string()
                    }),
            );
        }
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

    /// The draggable rail between sidebar and content — the
    /// `SidebarRail` + `useResizeDrag` port (issue #749). gpui's drag
    /// threshold (~2px of `MouseMoveEvent` travel) replaces the
    /// pointer-capture session; `on_drag_move` applies the delta live
    /// and the first render after `active_drag` clears commits +
    /// persists the width (`finish(commit)`). Double-click resets to
    /// the default like `SidebarRail onDoubleClick`.
    fn render_sidebar_rail(
        &self,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let _ = window;
        let ghost_view = cx.entity().downgrade();
        let move_view = cx.entity().downgrade();
        div()
            .id("shell.sidebar-rail")
            .debug_selector(|| "shell.sidebar-rail".to_string())
            .w(px(5.0))
            .h_full()
            .flex_shrink_0()
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(|s| s.bg(p.sidebar_row_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, ev: &MouseDownEvent, _win, cx| {
                    if ev.click_count >= 2 {
                        view.sidebar_width = SIDEBAR_DEFAULT_WIDTH;
                        view.persist_save();
                        cx.notify();
                    }
                }),
            )
            .on_drag(SidebarResize, move |_payload, _offset, window, cx| {
                // Drag start (past the threshold): anchor the session
                // at the current width + pointer x — the
                // `useResizeDrag` `startX`/`width` pair.
                let _ = ghost_view.update(cx, |view, cx| {
                    view.sidebar_resize = Some(SidebarResizeSession {
                        start_x: window.mouse_position().x,
                        start_width: view.sidebar_width,
                    });
                    cx.notify();
                });
                make_drag_ghost(&ghost_view, window, cx)
            })
            .on_drag_move::<SidebarResize>(move |ev: &DragMoveEvent<SidebarResize>, window, cx| {
                let _ = move_view.update(cx, |view, cx| {
                    if let Some(session) = view.sidebar_resize {
                        let dx =
                            f32::from(ev.event.position.x) - f32::from(session.start_x);
                        view.sidebar_width =
                            clamp_sidebar_width(session.start_width + dx, window);
                    }
                    cx.notify();
                });
            })
    }

    fn render_machine_header(
        &self,
        p: &Palette,
        group: &crate::model::SidebarGroup,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine_id = group.machine.id.clone();
        let machine_id_rc = machine_id.clone();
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
            // Right-click opens the machine context menu (issue #748)
            // even on disabled rows — the menu items gate themselves.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, ev: &MouseDownEvent, win, cx| {
                    view.open_machine_context_menu(
                        machine_id_rc.clone(),
                        ev.position,
                        win,
                        cx,
                    );
                }),
            )
    }

    fn render_workspace_row(
        &self,
        p: &Palette,
        row: &crate::model::WorkspaceRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine = row.machine.clone();
        let machine_rc = machine.clone();
        let ws_id = row.workspace_id.clone();
        let ws_id_rc = ws_id.clone();
        let title = row.title.clone();
        let agent_status = row.agent_status.clone();
        let meta = format!("{} tab(s) · {} pane(s)", row.tab_count, row.pane_count);
        let selected = row.selected;
        let hover_bg = p.sidebar_row_hover;
        let selected_bg = p.sidebar_row_selected;
        // Close affordance (issue #745) — the TS row exposes close
        // only through its right-click context menu, which the GPUI
        // host does not have yet; a persistent muted × routes to the
        // same `request_workspace_close` flow (confirm dialog or
        // `workspace.close`) the context menu item calls.
        let close_machine = row.machine.clone();
        let close_ws = row.workspace_id.clone();
        let close_title = row.title.clone();
        let close_panes = row.pane_count;
        let close_button = Button::new(
            SharedString::from(format!("workspace.close.{}.{}", row.machine, row.workspace_id)),
            "×",
        )
        .variant(ButtonVariant::Ghost)
        .size(ButtonSize::IconMicro)
        .selector(SharedString::from(format!(
            "workspace.close.{}.{}",
            row.machine, row.workspace_id
        )))
        .on_click(cx.listener(move |view, _ev, window, cx| {
            // The row's own click (select_workspace) sits up the
            // bubble chain — swallow it so × never also selects.
            cx.stop_propagation();
            view.request_workspace_close(
                close_machine.clone(),
                close_ws.clone(),
                close_title.clone(),
                close_panes,
                window,
                cx,
            );
        }))
        .render(p, false, false);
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
            .relative()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(selected, move |el| el.bg(selected_bg))
            // Insertion indicator (issue #749) — the TS `wsDrop`
            // edge bar, top/bottom per the hovered half.
            .when_some(
                self.workspace_drag_hover
                    .as_ref()
                    .filter(|h| h.id == row.workspace_id),
                |el, hover| {
                    let bar = div()
                        .absolute()
                        .left(px(4.0))
                        .right(px(4.0))
                        .h(px(2.0))
                        .bg(p.primary);
                    el.child(match hover.side {
                        DropSide::Before => bar.top(px(0.0)),
                        DropSide::After => bar.bottom(px(0.0)),
                    })
                },
            )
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
                    })
                    .child(close_button),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.sidebar_muted_foreground)
                    .child(meta),
            );
        el = el.on_click(cx.listener(move |view, _ev, _win, cx| {
            // Issue #435: the TS row pairs `selectWorkspace` with
            // `requestFocusHandoff` — arm the deferred pass so the
            // herdr-focused pane's terminal takes window focus. A
            // re-click of the shown workspace resolves immediately:
            // `workspace.focus` is a no-op and pushes no snapshot.
            let already = view.selected_machine == machine
                && view.selected_workspace.as_deref() == Some(ws_id.as_str());
            view.select_workspace(machine.clone(), ws_id.clone(), cx);
            view.arm_refocus(!already);
        }));
        // Right-click opens the workspace context menu (issue #748) —
        // Focus/Rename/New workspace here/Copy ID/Close per
        // `WorkspaceRow.tsx`.
        el = el.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, ev: &MouseDownEvent, win, cx| {
                view.open_workspace_context_menu(
                    machine_rc.clone(),
                    ws_id_rc.clone(),
                    ev.position,
                    win,
                    cx,
                );
            }),
        );
        // Drag-reorder (issue #749) — the `WorkspaceSidebar.tsx`
        // `wsDragProps` port: the payload carries the machine so
        // `can_drop` rejects cross-machine drops (`wsDrag.machine !==
        // machineId` upstream); the commit computes the pre-removal
        // `insert_index` inside that machine's ordered list.
        let drag_machine = row.machine.clone();
        let drag_ws = row.workspace_id.clone();
        let ghost_view = cx.entity().downgrade();
        let hover_view = cx.entity().downgrade();
        let hover_ws = row.workspace_id.clone();
        let drop_view = cx.entity().downgrade();
        let drop_machine = row.machine.clone();
        let drop_ws = row.workspace_id.clone();
        let can_drop_ws = drop_ws.clone();
        el = el
            .on_drag(
                WorkspaceDrag {
                    machine: drag_machine,
                    workspace_id: drag_ws,
                },
                move |_payload, _offset, window, cx| {
                    make_drag_ghost(&ghost_view, window, cx)
                },
            )
            .on_drag_move::<WorkspaceDrag>(
                move |ev: &DragMoveEvent<WorkspaceDrag>, _window, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        let side = if ev.event.position.y < ev.bounds.center().y {
                            DropSide::Before
                        } else {
                            DropSide::After
                        };
                        let _ = hover_view.update(cx, |view, cx| {
                            view.workspace_drag_hover = Some(DragHover {
                                id: hover_ws.clone(),
                                side,
                            });
                            cx.notify();
                        });
                    }
                },
            )
            .can_drop(move |value, _window, _cx| {
                value
                    .downcast_ref::<WorkspaceDrag>()
                    .map(|d| d.machine == drop_machine && d.workspace_id != can_drop_ws)
                    .unwrap_or(false)
            })
            .on_drop::<WorkspaceDrag>(move |payload, _window, cx| {
                let machine = payload.machine.clone();
                let dragged = payload.workspace_id.clone();
                let _ = drop_view.update(cx, |view, _cx| {
                    view.commit_workspace_drop(
                        &WorkspaceDrag {
                            machine,
                            workspace_id: dragged,
                        },
                        &drop_ws,
                    );
                });
            })
            .drag_over::<WorkspaceDrag>(move |style, _drag, _window, _cx| {
                style.bg(hover_bg)
            });
        el
    }

    /// The Agents shelf dock (issue #418) — the `md+` dock variant of
    /// `renderAgentShelfDock`: a shrink-0 region pinned under the
    /// workspace scroll with `max-h-[45%]` parity, where every shelf's
    /// toggle/count header stays outside its row list's scroll
    /// container. Expanded lists share the dock's height through
    /// flex-shrink (`min-h-0` + `overflow_y_scroll`), so scrolling one
    /// shelf's rows never carries any header away and the lists
    /// divide the available area.
    fn render_agents_dock(
        &self,
        p: &Palette,
        model: &ShellModel,
        multi_machine: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut dock = div()
            .id("shell.sidebar.agents")
            .debug_selector(|| "shell.sidebar.agents".to_string())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .max_h(gpui::relative(0.45))
            .min_h(px(0.0))
            .overflow_hidden()
            .border_t_1()
            .border_color(p.sidebar_border)
            .px(px(8.0))
            .pt(px(4.0))
            .pb(px(8.0))
            .gap(px(2.0));
        for shelf in &model.agents {
            dock = dock.child(self.render_agent_shelf(p, shelf, multi_machine, cx));
        }
        dock
    }

    /// One Agents shelf inside the dock — `CollapsibleSectionHeader`
    /// (leading chevron, muted/warning tone, trailing count) outside
    /// the row list's own scroll container, then the visible rows and
    /// the "Show N more" disclosure row inside it.
    fn render_agent_shelf(
        &self,
        p: &Palette,
        shelf: &AgentShelf,
        multi_machine: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let section = shelf.section;
        let expanded = self.agent_shelf_expanded(section);
        let limit = if agent_shelf_uncapped(section) {
            None
        } else {
            Some(self.agent_shelf_limit(section))
        };
        let (visible, hidden) = shelf_rows(&shelf.rows, expanded, limit);

        let mut el = div()
            .id(SharedString::from(format!("agents.shelf.{}", section.as_str())))
            .debug_selector({
                let name = section.as_str().to_string();
                move || format!("agents.shelf.{name}")
            })
            .flex()
            .flex_col()
            .flex_auto()
            .min_h(px(0.0));

        // Header — the fixed toggle/count row (never inside the row
        // scroll container, issue #418).
        let count = shelf.rows.len();
        let toggle_section = section;
        let header_tone = if section == AgentSection::Attention {
            p.warning_foreground
        } else {
            p.sidebar_muted_foreground
        };
        let header_hover = p.sidebar_row_hover;
        let header_fg = p.sidebar_foreground;
        el = el.child(
            div()
                .id(SharedString::from(format!("agents.shelf.toggle.{}", section.as_str())))
                .debug_selector({
                    let name = section.as_str().to_string();
                    move || format!("agents.shelf.toggle.{name}")
                })
                .h(px(32.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(header_tone)
                .hover(move |s| s.bg(header_hover).text_color(header_fg))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.0))
                        .child(if expanded { "▾" } else { "▸" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(shelf.label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(11.0))
                        .text_color(p.sidebar_muted_foreground)
                        .child(count.to_string()),
                )
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.toggle_agent_shelf(toggle_section, cx);
                })),
        );

        if visible.is_empty() {
            return el;
        }

        // Row list — its own scroll container inside the dock; the
        // "Show N more" disclosure row rides at the bottom of the
        // list like the TS `<li>` inside the shelf's `<ul>`.
        let mut list = div()
            .id(SharedString::from(format!("agents.shelf.list.{}", section.as_str())))
            .debug_selector({
                let name = section.as_str().to_string();
                move || format!("agents.shelf.list.{name}")
            })
            .flex()
            .flex_col()
            .flex_auto()
            .min_h(px(0.0))
            .overflow_y_scroll();
        for &row in &visible {
            list = list.child(self.render_agent_row(p, row, multi_machine, cx));
        }
        if expanded && hidden > 0 {
            let page = agent_shelf_page(section);
            let remaining = hidden.min(page);
            let more_section = section;
            let more_hover = p.sidebar_row_hover;
            list = list.child(
                div()
                    .id(SharedString::from(format!("agents.shelf.more.{}", section.as_str())))
                    .debug_selector({
                        let name = section.as_str().to_string();
                        move || format!("agents.shelf.more.{name}")
                    })
                    .h(px(36.0))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .mx(px(2.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .text_color(p.sidebar_muted_foreground)
                    .hover(move |s| s.bg(more_hover).text_color(p.sidebar_foreground))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(10.0))
                            .child("▾"),
                    )
                    .child(format!("Show {remaining} more"))
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.show_more_agent_shelf(more_section, cx);
                    })),
            );
        }
        el.child(list)
    }

    /// One Agents shelf row (issue #729) — the GPUI counterpart of the
    /// TS `AgentRow`'s two-line grammar, reduced to what the shell
    /// model honestly carries: context line (workspace · tab · machine),
    /// agent name + resolved state badge, work-target/identity meta.
    /// Click jumps to the agent's workspace and focuses its pane —
    /// the same `selectWorkspace` + `pane.focus` path the TS row takes.
    fn render_agent_row(
        &self,
        p: &Palette,
        row: &AgentRow,
        multi_machine: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine = row.machine.clone();
        let workspace_id = row.workspace_id.clone();
        let pane_id = row.pane_id.clone();
        let context = [
            row.workspace_title.clone(),
            row.tab_label.clone(),
            multi_machine.then(|| row.machine_label.clone()),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let meta = [
            row.work_target.clone(),
            // The server-reported `name` stays visible when a display
            // alias leads the row (issue #729).
            row.agent_name.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
        let name = row.name.clone();
        let focused = row.focused;
        let hover_bg = p.sidebar_row_hover;
        let selected_bg = p.sidebar_row_selected;
        let icon_id = SharedString::from(format!(
            "agent.identity.{}.{}",
            row.machine,
            row.pane_id.clone().unwrap_or_default()
        ));
        let agent_kind = row.agent_kind.clone();
        let agent_status = row.status.clone();

        // Issue #419: the left edge is the unified identity/status glyph
        // (brand mark + perimeter ring + state marker), vertically
        // centered against the two-line content block — the TS
        // `AgentRow` flex pair. The resolved state name stays in the
        // hover card/shelf, never printed on the row (issue #381).
        let mut content = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(1.0));
        if !context.is_empty() {
            content = content.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.sidebar_muted_foreground)
                    .child(context),
            );
        }
        let mut title_line = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.0))
                    .font_weight(if focused {
                        gpui::FontWeight::MEDIUM
                    } else {
                        gpui::FontWeight::NORMAL
                    })
                    .text_color(p.sidebar_foreground)
                    .child(name),
            );
        if !meta.is_empty() {
            title_line = title_line.child(
                div()
                    .flex_shrink_0()
                    .max_w(px(160.0))
                    .text_size(px(11.0))
                    .text_color(p.sidebar_muted_foreground)
                    .child(meta),
            );
        }
        content = content.child(title_line);

        let mut el = div()
            .id(SharedString::from(format!(
                "agent.{}.{}",
                row.machine,
                row.pane_id.clone().unwrap_or_default()
            )))
            .debug_selector({
                let m = row.machine.clone();
                let pane = row.pane_id.clone().unwrap_or_default();
                move || format!("agent.item.{m}:{pane}")
            })
            .px(px(8.0))
            .py(px(4.0))
            .mb(px(2.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .when(focused, move |el| el.bg(selected_bg))
            .child(agent_identity::agent_identity_for_status(
                p,
                agent_kind.as_deref(),
                agent_status.as_deref(),
                agent_identity::AgentIconSize::Md,
                icon_id,
            ))
            .child(content);
        // Hover card (issue #754) — `AgentHoverCard.tsx`: true
        // mouse-enter/leave via gpui `on_hover`; the card content
        // re-resolves from the model each render.
        let hover_view = cx.entity().downgrade();
        let hover_machine = row.machine.clone();
        let hover_pane = row.pane_id.clone();
        el = el.on_hover(move |hovered, window, cx| {
            let pos = window.mouse_position();
            let _ = hover_view.update(cx, |view, cx| {
                view.set_agent_hover_card(&hover_machine, &hover_pane, *hovered, pos, cx);
            });
        });
        el.on_click(cx.listener(move |view, _ev, window, cx| {
            view.focus_agent_row(
                machine.clone(),
                workspace_id.clone(),
                pane_id.clone(),
                window,
                cx,
            );
        }))
    }

    /* ---------------------------- notices (#752) ------------------------ */

    /// The notice-toast overlay — `NoticeToasts.tsx` + the toast card
    /// of `src/components/ui/toast.tsx`. The stack anchors at
    /// `settings.notifications.position` (`NOTIFICATIONS_DEFAULTS` =
    /// top-right); top positions clear the 52px topbar + 36px tabstrip
    /// band, the `--workspace-topbar-height` offset of the TS surface.
    ///
    /// The container is a plain `Div` — no `id`, no hitbox — so
    /// pointer events pass through to the shell except on the cards
    /// themselves (toasts are non-modal, unlike the palette/dialog
    /// backdrops which call `.occlude()`).
    fn render_notices(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let pos = self.settings.notifications.position;
        let top = matches!(
            pos,
            NotificationPosition::TopLeft
                | NotificationPosition::TopCenter
                | NotificationPosition::TopRight
        );
        let center = matches!(
            pos,
            NotificationPosition::TopCenter | NotificationPosition::BottomCenter
        );
        let end = matches!(
            pos,
            NotificationPosition::TopRight | NotificationPosition::BottomRight
        );

        let mut overlay = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .px(px(12.0))
            .gap(px(8.0));
        overlay = if top {
            overlay
                .justify_start()
                .pt(px(TOPBAR_HEIGHT + TABSTRIP_HEIGHT + 8.0))
                .pb(px(12.0))
        } else {
            overlay.justify_end().pt(px(12.0)).pb(px(12.0))
        };
        overlay = if center {
            overlay.items_center()
        } else if end {
            overlay.items_end()
        } else {
            overlay.items_start()
        };

        for notice in self.notice_store.notices() {
            overlay = overlay.child(self.render_notice(p, notice, cx));
        }
        overlay
    }

    /// One toast card — title, secondary line, muted context meta and
    /// the "Open" action (`focusAgent` in attention.ts → the same
    /// `focus_agent_row` path the Agents shelf rows take) plus a
    /// dismiss control. The accent dot stands in for the TS toast
    /// type icon (`toastTypeFor`: attention → warning, done →
    /// success, info/error → their own tones).
    fn render_notice(
        &self,
        p: &Palette,
        notice: &Notice,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let accent = match notice.kind {
            NoticeKind::Attention => {
                if notice.status.as_deref() == Some("done") {
                    p.success
                } else {
                    p.warning
                }
            }
            NoticeKind::Info => p.info,
            NoticeKind::Error => p.destructive,
        };
        let id = notice.id;
        let title = notice.title.clone();
        let body = notice.body.clone();
        let context = notice.context.clone();
        let action = notice.action.clone();
        // The Open action needs a pane to focus — `focus_agent_row`
        // no-ops without one, so a pane-less notice renders no dead
        // button (honest absence, like the TS sink which would send
        // `pane.focus` with an undefined id).
        let open_target = action
            .as_ref()
            .filter(|a| a.pane_id.as_deref().is_some_and(|p| !p.is_empty()))
            .map(|a| (a.machine.clone(), a.workspace_id.clone(), a.pane_id.clone()));

        let mut card = div()
            .id(SharedString::from(format!("notice.{id}")))
            .debug_selector({
                let id = id;
                move || format!("notice.item.{id}")
            })
            .w(px(340.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p(px(12.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_none()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded_full()
                            .bg(accent),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.popover_foreground)
                            .child(title),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("notice.dismiss.{id}")),
                            "×",
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::IconSm)
                        .selector(SharedString::from(format!("notice.dismiss.{id}")))
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            view.notice_store.dismiss(id);
                            cx.notify();
                        }))
                        .render(p, false, false),
                    ),
            );
        if let Some(body) = body.filter(|b| !b.is_empty()) {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child(body),
            );
        }
        if let Some(context) = context.filter(|c| !c.is_empty()) {
            card = card.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(context),
            );
        }
        if let Some((machine, workspace_id, pane_id)) = open_target {
            let label = action
                .as_ref()
                .map(|a| a.label.clone())
                .unwrap_or_else(|| "Open".to_string());
            card = card.child(
                div().flex().justify_end().child(
                    Button::new(
                        SharedString::from(format!("notice.open.{id}")),
                        label,
                    )
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .selector(SharedString::from(format!("notice.open.{id}")))
                    .on_click(cx.listener(move |view, _ev, window, cx| {
                        // `actionProps.onClick` parity: run the focus
                        // jump, then dismiss the toast.
                        view.notice_store.dismiss(id);
                        view.focus_agent_row(
                            machine.clone(),
                            workspace_id.clone(),
                            pane_id.clone(),
                            window,
                            cx,
                        );
                    }))
                    .render(p, false, false),
                ),
            );
        }
        card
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
                view.persist_save();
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
        let content_machine = content.machine.clone();
        for tab in &content.tabs {
            let tab_id = tab.tab_id.clone();
            let tab_id_rc = tab_id.clone();
            let selected = tab.selected;
            let tab_selected = selected;
            let title = tab.title.clone();
            let agent = tab.agent_status.clone();
            let hover_bg = p.accent;
            let selected_bg = p.secondary;
            // Hover-reveal close affordance (issue #745) — the TS
            // TabStrip keeps `pe-7` reserved and fades the × in on
            // hover/focus; the GPUI host has no context menu yet, so
            // the pill carries the same close action as a small
            // ghost button revealed via `group_hover`.
            let group_name = SharedString::from(format!("tab.{}", tab.tab_id));
            let close_machine = content_machine.clone();
            let close_tab_id = tab_id.clone();
            let close_button = Button::new(
                SharedString::from(format!("tab.close.{}", tab.tab_id)),
                "×",
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::IconMicro)
            .selector(SharedString::from(format!("tab.close.{}", tab.tab_id)))
            .on_click(cx.listener(move |view, _ev, _win, cx| {
                // The pill's own click (focus_tab) sits up the bubble
                // chain — swallow it so × never also focuses.
                cx.stop_propagation();
                view.close_tab(close_machine.clone(), close_tab_id.clone(), cx);
            }))
            .render(p, false, false)
            .opacity(0.0)
            .group_hover(group_name.clone(), |s| s.opacity(1.0));
            // Drag-reorder captures (issue #749) — cloned before the
            // pill chain moves `tab_id` into its click/context
            // closures.
            let drag_tab = tab_id.clone();
            let hover_tab = tab_id.clone();
            let drop_tab = tab_id.clone();
            let can_drop_tab = tab_id.clone();
            let ghost_view = cx.entity().downgrade();
            let hover_view = cx.entity().downgrade();
            let drop_view = cx.entity().downgrade();
            let mut pill = div()
                .id(SharedString::from(format!("tab.{}", tab.tab_id)))
                .debug_selector({
                    let id = tab_id.clone();
                    move || format!("tab.item.{id}")
                })
                .group(group_name)
                .relative()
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
                // Insertion indicator (issue #749) — the TS
                // `tabDrop` edge bar on the hovered pill's
                // before/after half.
                .when_some(
                    self.tab_drag_hover
                        .as_ref()
                        .filter(|h| h.id == tab_id),
                    |el, hover| {
                        let bar = div()
                            .absolute()
                            .top(px(2.0))
                            .bottom(px(2.0))
                            .w(px(2.0))
                            .bg(p.primary);
                        el.child(match hover.side {
                            DropSide::Before => bar.left(px(0.0)),
                            DropSide::After => bar.right(px(0.0)),
                        })
                    },
                )
                .child(title)
                .when_some(agent, |el, st| {
                    el.child(
                        Badge::new(SharedString::from(format!("tab.agent.{tab_id}")), st)
                            .variant(badge_variant(status_tone(tab.agent_status.as_deref())))
                            .size(ui_kit::primitives::BadgeSize::Sm)
                            .render(p),
                    )
                })
                .child(close_button)
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    // Issue #435: the TS tab pill pairs `tab.focus`
                    // with `requestFocusHandoff` — including re-clicks
                    // of the selected tab, which resolve against the
                    // current snapshot (no focus change, no push).
                    view.focus_tab(tab_id.clone(), cx);
                    view.arm_refocus(!tab_selected);
                }))
                // Right-click opens the tab context menu (issue
                // #748) — Focus/Rename/Move/Close per `TabStrip.tsx`.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, ev: &MouseDownEvent, win, cx| {
                        view.open_tab_context_menu(
                            tab_id_rc.clone(),
                            ev.position,
                            win,
                            cx,
                        );
                    }),
                );
            // Drag-reorder (issue #749) — the `TabStrip.tsx` drag
            // layer port: payload is the tab id, `can_drop` rejects
            // self-drops, the commit maps the hovered half to the
            // pre-removal `insert_index` (`tab.move`).
            pill = pill
                .on_drag(
                    TabDrag {
                        tab_id: drag_tab,
                    },
                    move |_payload, _offset, window, cx| {
                        make_drag_ghost(&ghost_view, window, cx)
                    },
                )
                .on_drag_move::<TabDrag>(move |ev: &DragMoveEvent<TabDrag>, _window, cx| {
                    if ev.bounds.contains(&ev.event.position) {
                        let side = if ev.event.position.x < ev.bounds.center().x {
                            DropSide::Before
                        } else {
                            DropSide::After
                        };
                        let _ = hover_view.update(cx, |view, cx| {
                            view.tab_drag_hover = Some(DragHover {
                                id: hover_tab.clone(),
                                side,
                            });
                            cx.notify();
                        });
                    }
                })
                .can_drop(move |value, _window, _cx| {
                    value
                        .downcast_ref::<TabDrag>()
                        .map(|d| d.tab_id != can_drop_tab)
                        .unwrap_or(false)
                })
                .on_drop::<TabDrag>(move |payload, _window, cx| {
                    let dragged = payload.tab_id.clone();
                    let _ = drop_view.update(cx, |view, _cx| {
                        view.commit_tab_drop(&dragged, &drop_tab);
                    });
                })
                .drag_over::<TabDrag>(move |style, _drag, _window, _cx| style.bg(hover_bg));
            strip = strip.child(pill);
        }
        // Trailing "+" — the TS `HeaderIconButton` "New tab"
        // (`tab.create {workspace_id, focus: true}`).
        let new_tab_machine = content_machine.clone();
        let new_tab_ws = content.workspace_id.clone().unwrap_or_default();
        strip = strip.child(
            Button::new("tab.new", "+")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::IconMicro)
                .selector("tab.new".to_string())
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.new_tab(new_tab_machine.clone(), new_tab_ws.clone(), cx);
                }))
                .render(p, false, false),
        );
        strip
    }

    /// Canvas session-state resolution (issue #421) — the
    /// `resolveCanvasSession` inputs assembled from the shell model +
    /// data source. `summary` machines count as pending: their
    /// snapshot is list data awaiting the full-detail upgrade, the
    /// same `connecting` treatment the TS probe flag gets.
    fn canvas_session_state(&self, model: &ShellModel) -> CanvasSessionState {
        let machine = model.selected_machine.as_str();
        let snapshot_held = self.snapshot_for(machine).is_some();
        let summary = match &self.data {
            DataSource::Live(b) => b.is_summary(machine),
            DataSource::Fixture(_) => false,
        };
        let group = model.sidebar.iter().find(|g| g.machine.id == machine);
        let mm = group.map(|g| &g.machine);
        resolve_canvas_session(&CanvasSessionInput {
            snapshot_held,
            live: snapshot_held && !summary,
            enabled: mm.map(|m| m.enabled).unwrap_or(true),
            status: mm.map(|m| m.status.as_str()),
            machine_error: mm.and_then(|m| m.error.as_deref()),
            pending: model.pending_machines.iter().any(|m| m == machine) || summary,
        })
    }

    /// Restrained session-state notice for the canvas (issue #421) —
    /// the `Empty size="compact"` presentations of WorkspaceCanvas:
    /// centered muted text, at most one recovery action. Loading and
    /// connecting are plain status lines (no spinner pretending
    /// progress); stale/down share the Reconnect affordance; disabled
    /// points at Settings → Connections; error offers Retry.
    fn render_canvas_session(
        &self,
        p: &Palette,
        session: &CanvasSessionState,
        model: &ShellModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let machine = model.selected_machine.clone();
        let group = model
            .sidebar
            .iter()
            .find(|g| g.machine.id == machine)
            .map(|g| &g.machine);
        let label = group
            .map(|m| m.label.clone())
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| machine.clone());

        let (title, detail, action): (String, Option<String>, Option<CanvasAction>) =
            match session {
                CanvasSessionState::Connecting => {
                    (format!("Connecting to {label}…"), None, None)
                }
                CanvasSessionState::Loading => {
                    ("Loading session…".to_string(), None, None)
                }
                CanvasSessionState::Stale | CanvasSessionState::Down => {
                    let status = group
                        .map(|m| m.status.replace('_', " "))
                        .filter(|s| !s.is_empty() && s != "unknown")
                        .unwrap_or_else(|| "offline".to_string());
                    (
                        format!("{label} is {status}"),
                        Some(
                            group
                                .and_then(|m| m.detail.clone())
                                .filter(|d| !d.trim().is_empty())
                                .unwrap_or_else(|| {
                                    "Reconnect to view live panes.".to_string()
                                }),
                        ),
                        Some(CanvasAction::Reconnect),
                    )
                }
                CanvasSessionState::Disabled => (
                    format!("{label} is disabled"),
                    Some(
                        "Enable this machine in Settings → Connections to view its panes."
                            .to_string(),
                    ),
                    Some(CanvasAction::OpenConnections),
                ),
                CanvasSessionState::Error(message) => (
                    format!("Could not reach {label}"),
                    Some(message.clone()),
                    Some(CanvasAction::Retry),
                ),
                // `Live` never reaches this renderer — render_canvas
                // handles it; kept for exhaustiveness.
                CanvasSessionState::Live => (String::new(), None, None),
            };

        let mut el = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child(title),
            );
        if let Some(detail) = detail.filter(|d| !d.is_empty()) {
            el = el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child(detail),
            );
        }
        match action {
            Some(CanvasAction::Reconnect) | Some(CanvasAction::Retry) => {
                let machine_for_click = machine.clone();
                let label_text = if matches!(action, Some(CanvasAction::Retry)) {
                    "Retry"
                } else {
                    "Reconnect"
                };
                el = el.child(
                    div().pt(px(4.0)).child(
                        Button::new(
                            SharedString::from(format!("canvas.retry.{machine}")),
                            label_text,
                        )
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .selector(SharedString::from(format!("canvas.retry.{machine}")))
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            // `ensureMachine(machine)` — the
                            // `machine_connect` client frame; fixture
                            // mounts record it for assertions.
                            view.machine_frame(serde_json::json!({
                                "type": "machine_connect",
                                "machine": machine_for_click,
                            }));
                            cx.notify();
                        }))
                        .render(p, false, false),
                    ),
                );
            }
            Some(CanvasAction::OpenConnections) => {
                el = el.child(
                    div().pt(px(4.0)).child(
                        Button::new("canvas.open-connections", "Open Connections")
                            .variant(ButtonVariant::Outline)
                            .size(ButtonSize::Sm)
                            .selector("canvas.open-connections".to_string())
                            .on_click(cx.listener(|view, _ev, window, cx| {
                                view.open_settings_section(
                                    SettingsSection::Connections,
                                    window,
                                    cx,
                                );
                            }))
                            .render(p, false, false),
                    ),
                );
            }
            None => {}
        }
        el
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

        // Session-state contract (issue #421): stale/down/disabled/
        // error/connecting/loading are distinct restrained states —
        // never one explanatory empty canvas. Only `Live` renders the
        // workspace view; a held snapshot on a stale machine stays
        // last-known data and is NOT shown as live panes.
        let session = self.canvas_session_state(model);
        if session != CanvasSessionState::Live {
            return canvas.child(self.render_canvas_session(p, &session, model, cx));
        }

        match &model.content {
            None => {
                // `Live` implies a held snapshot, which always builds
                // content — this arm is a defensive fallback only.
                canvas = canvas.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(p.muted_foreground)
                        .child("Loading session…"),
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
                    if content.workspace_id.is_none() {
                        // Genuine herdr empty state (issue #421): the
                        // session survives its last workspace
                        // (`close_workspaces` keeps the server alive),
                        // so "No workspaces" gets the restrained
                        // treatment + the `workspace.create` recovery
                        // path — never the old catch-all explainer.
                        let machine_for_click = content.machine.clone();
                        let ws_label = model
                            .sidebar
                            .iter()
                            .find(|g| g.machine.id == content.machine)
                            .map(|g| g.machine.label.clone())
                            .filter(|l| !l.trim().is_empty())
                            .unwrap_or_else(|| content.machine.clone());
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
                                        .text_size(px(14.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.muted_foreground)
                                        .child("No workspaces"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(p.muted_foreground)
                                        .child(format!(
                                            "{ws_label} has no workspaces in this herdr session."
                                        )),
                                )
                                .child(
                                    div()
                                        .pt(px(4.0))
                                        .child(
                                            Button::new(
                                                "canvas.new-workspace",
                                                "New workspace",
                                            )
                                            .variant(ButtonVariant::Outline)
                                            .size(ButtonSize::Sm)
                                            .selector("canvas.new-workspace".to_string())
                                            .on_click(cx.listener(
                                                move |view, _ev, _win, cx| {
                                                    // `newWorkspace(machine)`:
                                                    // `workspace.create
                                                    // {focus:true}` then back
                                                    // to the default route.
                                                    view.bridge_rpc_mut(
                                                        &machine_for_click,
                                                        "workspace.create",
                                                        serde_json::json!({
                                                            "focus": true
                                                        }),
                                                    );
                                                    view.selected_workspace = None;
                                                    cx.notify();
                                                },
                                            ))
                                            .render(p, false, false),
                                        ),
                                ),
                        );
                    } else {
                        // Workspace resolved but zero panes — herdr
                        // never persists a pane-less tab, so this is
                        // anomalous/transient only; report plainly and
                        // let the next pushed snapshot resolve it.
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
                }
                for pane in &content.canvas {
                    canvas = canvas.child(self.render_pane(
                        p,
                        pane,
                        &content.machine,
                        content.can_drag_panes,
                        cx,
                    ));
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
        can_drag_panes: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (x, y, w, h) = pane.frame;
        let pane_id = pane.pane_id.clone();
        let focused = pane.focused;
        let closed = pane.closed;
        let title = pane.title.clone();
        let state_text = pane_state_text(pane);
        // Split-boundary emphasis (issue #432, `PaneFrameEmphasis`
        // from `pane_canvas_view`): single-pane and zoomed layouts
        // draw no frame at all; multi-pane splits get a hairline —
        // focused panes a slightly stronger neutral hairline, never
        // a card frame or full-focus ring (interaction.md §1).
        let frame_border = match pane.emphasis {
            PaneFrameEmphasis::None => None,
            PaneFrameEmphasis::Focused => Some(p.foreground.opacity(0.2)),
            PaneFrameEmphasis::Unfocused => Some(p.border),
        };
        let pane_for_click = pane_id.clone();
        let pane_already_focused = focused;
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
        // Pane drag-swap captures (issue #749) — the `WorkspaceCanvas.
        // tsx` `paneDnd` port. The drag *source* is the 28px chrome
        // strip only: a press-drag that starts over the terminal
        // surface would race `TerminalView`'s own pointer reporting
        // to the pty (the TS whole-frame HTML5 drag has no GPUI
        // equivalent that stays clear of it), so the title bar is the
        // honest handle; the drop target stays the whole pane body.
        let pane_drag_id = pane_id.clone();
        let pane_ghost_view = cx.entity().downgrade();
        let pane_drop_view = cx.entity().downgrade();
        let pane_drop_id = pane_id.clone();
        let pane_drop_can_id = pane_id.clone();
        let drop_ring = p.ring;
        // The mounted terminal surface for this pane (issue #641) —
        // `None` for no-terminal/closed/detached states, which keep
        // the honest placeholder caption.
        let term_entry = self.terminals.get(&terminal_key(machine, &pane.pane_id));
        let terminal = term_entry.map(|t| t.view.clone());
        let has_terminal = terminal.is_some();
        // BEL dot (issue #752): the `bell` flag `PaneTerminal.tsx`
        // renders for 900 ms after `onBell`.
        let bell_active = term_entry.map(|t| t.bell_active()).unwrap_or(false);
        // Find bar (issue #750): rendered inside this pane's terminal
        // region while the bar is bound to it — computed ahead of the
        // element chain because `render_find_bar` needs `cx`.
        let pane_key = terminal_key(machine, &pane.pane_id);
        let find_bar = if has_terminal
            && self
                .find
                .as_ref()
                .map(|f| f.pane == pane_key)
                .unwrap_or(false)
        {
            Some(self.render_find_bar(p, &pane_key, cx))
        } else {
            None
        };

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
                    .when_some(frame_border, |el, color| {
                        el.border_1().border_color(color)
                    })
                    .bg(p.card)
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(frame_border.is_some(), move |el| {
                        el.hover(move |s| s.border_color(hover_border))
                    })
                    .child(
                        // Pane chrome strip: title + state badge —
                        // also the drag-swap handle (issue #749).
                        div()
                            .id(SharedString::from(format!("pane.chrome.{pane_id}")))
                            .debug_selector({
                                let id = pane_id.clone();
                                move || format!("pane.chrome.{id}")
                            })
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .border_b_1()
                            .border_color(p.border)
                            .when(can_drag_panes, move |el| {
                                let ghost_view = pane_ghost_view.clone();
                                let payload = PaneDrag {
                                    pane_id: pane_drag_id.clone(),
                                };
                                el.on_drag(
                                    payload,
                                    move |_p, _o, window, cx| {
                                        make_drag_ghost(&ghost_view, window, cx)
                                    },
                                )
                            })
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
                                // Containing block for the find bar's
                                // absolute overlay (issue #750).
                                .relative()
                                .child(view)
                                .when_some(find_bar, |el, bar| el.child(bar)),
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
                    // BEL indicator (issue #752): the TS `onBell` dot —
                    // `absolute left-2 top-2` over the terminal, 900 ms.
                    // Anchored to the pane frame (the body's positioned
                    // ancestor); sits just under the 28px chrome strip.
                    .when(bell_active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(12.0))
                                .top(px(36.0))
                                .w(px(8.0))
                                .h(px(8.0))
                                .rounded_full()
                                .bg(p.primary)
                                .debug_selector(|| "pane.bell".to_string()),
                        )
                    })
                    // Hover card (issue #754) — `PaneContextCard`
                    // honest subset: pane/workspace identity +
                    // related agents on mouse-enter.
                    .on_hover({
                        let hover_view = cx.entity().downgrade();
                        let hover_machine = machine.to_string();
                        let hover_pane = pane_id.clone();
                        move |hovered, window, cx| {
                            let pos = window.mouse_position();
                            let _ = hover_view.update(cx, |view, cx| {
                                view.set_pane_hover_card(
                                    &hover_machine,
                                    &hover_pane,
                                    *hovered,
                                    pos,
                                    cx,
                                );
                            });
                        }
                    })
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.focus_pane(pane_for_click.clone(), cx);
                        // Issue #435: `pane.focus` on an already-focused
                        // pane pushes no snapshot — resolve the handoff
                        // against the current one instead of waiting.
                        view.arm_refocus(!pane_already_focused);
                    }))
                    // Pane drag-swap drop target (issue #749) — the
                    // TS `dnd.dropTarget` ring + `onDrop` →
                    // `pane.swap {source_pane_id, target_pane_id}`.
                    // Gated on `can_drag_panes` (!zoomed && >1 pane),
                    // the same condition the TS `dnd` prop uses.
                    .when(can_drag_panes, move |el| {
                        let drop_view = pane_drop_view.clone();
                        let drop_id = pane_drop_id.clone();
                        let can_id = pane_drop_can_id.clone();
                        el.on_drop::<PaneDrag>(move |payload, _window, cx| {
                            let source = payload.pane_id.clone();
                            let _ = drop_view.update(cx, |view, _cx| {
                                view.commit_pane_swap(&source, &drop_id);
                            });
                        })
                        .can_drop(move |value, _window, _cx| {
                            value
                                .downcast_ref::<PaneDrag>()
                                .map(|d| d.pane_id != can_id)
                                .unwrap_or(false)
                        })
                        .drag_over::<PaneDrag>(move |style, _drag, _window, _cx| {
                            style.border_color(drop_ring)
                        })
                    })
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
            .bg(p.overlay_scrim)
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

    /// Right-click context menu overlay (issue #748) — cursor-anchored
    /// popover, not a centered dialog: a full-window occluding backdrop
    /// blocks the shell beneath (same trick as the palette scrim) and
    /// the panel's `on_mouse_down_out` closes on any press outside it.
    /// Rows are ui-kit `MenuItem`s; keyboard navigation rides the
    /// menu focus handle (Esc/arrows/Enter).
    fn render_context_menu(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let backdrop = div()
            .id("contextmenu.backdrop")
            .debug_selector(|| "contextmenu.backdrop".to_string())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            // Modal-equivalent mouse block: while the menu is open the
            // shell rows underneath are unreachable — the same posture
            // the palette/goto scrims take (issue #657 note).
            .occlude();
        let Some(menu) = self.context_menu.as_ref() else {
            return backdrop.into_any_element();
        };
        let position = menu.position;
        let mut panel = div()
            .id("contextmenu.panel")
            .debug_selector(|| "contextmenu.panel".to_string())
            .track_focus(&self.context_menu_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_context_menu_key(event, window, cx);
            }))
            // Any button pressed outside the panel bounds closes the
            // menu — capture phase, so it runs before the target's own
            // handlers (the backdrop swallows the press itself).
            .on_mouse_down_out(cx.listener(|view, _ev, window, cx| {
                view.close_context_menu(window, cx);
            }))
            .absolute()
            .left(position.x)
            .top(position.y)
            .min_w(px(200.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p.border)
            .bg(p.popover)
            .shadow_lg()
            // The panel's own hitbox keeps presses on its padding from
            // reaching the backdrop close path — `on_mouse_down_out`
            // already excluded in-bounds presses, this just occludes.
            .occlude();
        for (idx, entry) in menu.items.iter().enumerate() {
            panel = panel.child(self.render_context_menu_item(p, entry, idx, cx));
        }
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(backdrop)
            .child(panel)
            .into_any_element()
    }

    fn render_context_menu_item(
        &self,
        p: &Palette,
        entry: &ContextMenuItem,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if entry.separator {
            return Separator::new(SharedString::from(format!(
                "contextmenu.sep.{index}"
            )))
            .render(p)
            .mx(px(4.0))
            .my(px(4.0))
            .into_any_element();
        }
        let selected = self
            .context_menu
            .as_ref()
            .map(|m| m.index == index)
            .unwrap_or(false);
        let mut item = MenuItem::new(
            SharedString::from(format!("contextmenu.item.{}", entry.id)),
            entry.label.clone(),
        )
        .destructive(entry.destructive)
        .disabled(entry.disabled)
        .selected(selected);
        if let Some(action) = entry.action.clone() {
            item = item.on_click(cx.listener(move |view, _ev, window, cx| {
                view.run_context_action(action.clone(), window, cx);
            }));
        }
        let selector_id = entry.id;
        item.render(p)
            .debug_selector(move || format!("contextmenu.item.{selector_id}"))
            .into_any_element()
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
            .bg(p.overlay_scrim)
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
        let verdict = plugins::plugin_verdict(
            entry,
            self.machine_version(machine).as_deref(),
            self.host_platform(machine),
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
        let args_key = (entry.plugin_id.clone(), command.to_string());
        let args_active = self.plugin_args_active.as_ref() == Some(&args_key);
        let args_draft = self.plugin_args_draft(&entry.plugin_id, command).to_string();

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
                            let argv = view.plugin_args_argv(&plugin_id_for_click, &command_for_click);
                            view.run_plugin_command(
                                plugin_id_for_click.clone(),
                                command_for_click.clone(),
                                argv,
                                cx,
                            );
                        }))
                        .render(p, false, false),
                    ),
            );

        // Args field (issue #716): every advertised command may take
        // structured argv — the plugin's `usage` error names what it
        // needs when the field cannot express it. Inactive fields are
        // click targets that claim `plugin_args_focus`; the active one
        // tracks the handle and owns keystrokes until Enter/Esc.
        let args_pid = entry.plugin_id.clone();
        let args_cmd = command.to_string();
        let args_input = Input::new(SharedString::from(format!(
            "plugins.args.{}.{}",
            entry.plugin_id, command
        )))
        .value(args_draft)
        .placeholder("arguments (space-separated)")
        .disabled(!usable)
        .focused(args_active)
        .render(p);
        let args_field = if args_active {
            div()
                .id(SharedString::from(format!(
                    "plugins.args.{}.{}",
                    entry.plugin_id, command
                )))
                .debug_selector({
                    let pid = entry.plugin_id.clone();
                    let cmd = command.to_string();
                    move || format!("plugins.args.{pid}.{cmd}")
                })
                .track_focus(&self.plugin_args_focus)
                .on_key_down(cx.listener(|view, event, window, cx| {
                    view.handle_plugin_args_key(event, window, cx);
                }))
                .child(args_input)
        } else {
            div()
                .id(SharedString::from(format!(
                    "plugins.args.{}.{}",
                    entry.plugin_id, command
                )))
                .debug_selector({
                    let pid = entry.plugin_id.clone();
                    let cmd = command.to_string();
                    move || format!("plugins.args.{pid}.{cmd}")
                })
                .on_click(cx.listener(move |view, _ev, window, cx| {
                    view.focus_plugin_args(args_pid.clone(), args_cmd.clone(), window, cx);
                }))
                .child(args_input)
        };
        row = row.child(args_field);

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
        // Settings search (issue #753) — the TS `query`/`SETTING_SEARCH`
        // port: the nav search field filters section rows and lists
        // row-level results under a "Settings" group; a result click
        // switches the section (`openSetting`'s navigate half).
        let searching = !self.settings_query.trim().is_empty();
        let visible_sections = settings_sections_matching(&self.settings_query);
        let search_results = setting_search_results(&self.settings_query);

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

        // Search row — ui-kit Input is the visual contract; the query
        // text is edited by `handle_settings_key` while
        // `settings_search_active` (click or `/`). The trailing hint
        // mirrors the TS `Kbd /` / clear-button swap.
        let search_row = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(2.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        Input::new("settings.search")
                            .value(self.settings_query.clone())
                            .placeholder("Search")
                            .focused(self.settings_search_active)
                            .render(p)
                            .debug_selector(|| "settings.search".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                view.settings_search_active = true;
                                cx.notify();
                            })),
                    ),
            );
        nav = nav.child(if searching {
            search_row.child(
                Button::new("settings.search.clear", "×")
                    .variant(ButtonVariant::GhostMuted)
                    .size(ButtonSize::Micro)
                    .selector("settings.search.clear".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.settings_query.clear();
                        // TS refocuses the input after clearing.
                        view.settings_search_active = true;
                        cx.notify();
                    }))
                    .render(p, false, false),
            )
        } else {
            search_row.child(Kbd::new("settings.search.kbd", "/").render(p))
        });

        if searching && visible_sections.is_empty() && search_results.is_empty() {
            nav = nav.child(
                div()
                    .px(px(10.0))
                    .py(px(16.0))
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("No settings found"),
            );
        }

        for section in visible_sections {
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

        // Row-level results — the TS "Settings" group under the
        // filtered section nav; each row jumps to its section.
        if !search_results.is_empty() {
            nav = nav.child(
                div()
                    .px(px(10.0))
                    .pt(px(8.0))
                    .pb(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.muted_foreground)
                    .child("Settings"),
            );
            for entry in search_results {
                let target = *entry;
                nav = nav.child(
                    div()
                        .id(SharedString::from(format!(
                            "settings.search.result.{}",
                            entry.anchor
                        )))
                        .debug_selector({
                            let a = entry.anchor;
                            move || format!("settings.search.result.{a}")
                        })
                        .h(px(30.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(p.muted_foreground)
                        .hover(move |st| st.bg(p.accent))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(entry.label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground)
                                .child(entry.section.label()),
                        )
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            view.open_settings_result(target, cx);
                        })),
                );
            }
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
                    view.persist_save();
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
            .bg(p.overlay_scrim)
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
                    view.persist_save();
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
                    view.persist_save();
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

    /// Connections section — the `MachineRow` list of
    /// SettingsModal.tsx (issue #667): connect/disconnect/reconnect
    /// frames, the ssh action set (rename/enable-disable/remove →
    /// `MachineDialog`), and the "Add machine" header action.
    fn settings_connections(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut group = self.settings_group(p, "Machines");
        group = group.child(
            div()
                .px(px(12.0))
                .pb(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child("SSH endpoints and the local session herdr-t3 can attach to."),
                )
                .child(
                    Button::new("settings.machine.add", "Add machine")
                        .variant(ButtonVariant::Outline)
                        .size(ButtonSize::Sm)
                        .selector("settings.machine.add".to_string())
                        .on_click(cx.listener(|view, _ev, window, cx| {
                            view.open_machine_dialog(
                                MachineDialogMode::Add,
                                None,
                                window,
                            );
                            cx.notify();
                        }))
                        .render(p, false, false),
                ),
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
            // `machineConnectAction` — local cannot disconnect; online/
            // connecting/reconnecting offers Disconnect; disabled rows
            // offer nothing; the rest offer Connect/Reconnect.
            let connect = if m.kind == "local" {
                None
            } else if matches!(m.status.as_str(), "online" | "connecting" | "reconnecting") {
                Some(("Disconnect", "machine_disconnect"))
            } else if !m.enabled {
                None
            } else {
                Some((
                    if m.status != "offline" { "Reconnect" } else { "Connect" },
                    "machine_connect",
                ))
            };
            // Action cluster — the TS row's outline connect button,
            // then the ssh dropdown items as ghost buttons (no
            // DropdownMenu primitive in the GPUI host yet).
            let mut actions = div().flex().items_center().gap(px(4.0));
            if let Some((label, frame_type)) = connect {
                let machine_id = m.id.clone();
                let frame_type = frame_type.to_string();
                actions = actions.child(
                    Button::new(
                        SharedString::from(format!("settings.machine.{frame_type}.{}", m.id)),
                        label,
                    )
                    .variant(ButtonVariant::Outline)
                    .size(ButtonSize::Sm)
                    .selector(SharedString::from(format!(
                        "settings.machine.{frame_type}.{}",
                        m.id
                    )))
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.machine_frame(serde_json::json!({
                            "type": frame_type,
                            "machine": machine_id,
                        }));
                        cx.notify();
                    }))
                    .render(p, false, false),
                );
            }
            if m.kind == "ssh" {
                let machine_id = m.id.clone();
                let enabled = m.enabled;
                actions = actions
                    .child(
                        Button::new(
                            SharedString::from(format!("settings.machine.rename.{}", m.id)),
                            "Rename…",
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector(SharedString::from(format!(
                            "settings.machine.rename.{}",
                            m.id
                        )))
                        .on_click({
                            let machine_id = machine_id.clone();
                            cx.listener(move |view, _ev, window, cx| {
                                // Resolve the live MachineModel for seeds.
                                let model = view
                                    .model
                                    .sidebar
                                    .iter()
                                    .find(|g| g.machine.id == machine_id)
                                    .map(|g| g.machine.clone());
                                view.open_machine_dialog(
                                    MachineDialogMode::Rename,
                                    model.as_ref(),
                                    window,
                                );
                                cx.notify();
                            })
                        })
                        .render(p, false, false),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("settings.machine.toggle.{}", m.id)),
                            if enabled { "Disable" } else { "Enable" },
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector(SharedString::from(format!(
                            "settings.machine.toggle.{}",
                            m.id
                        )))
                        .on_click({
                            let machine_id = machine_id.clone();
                            cx.listener(move |view, _ev, _win, cx| {
                                view.machine_update_frame(machine_id.clone(), serde_json::json!({
                                    "enabled": !enabled,
                                }));
                                cx.notify();
                            })
                        })
                        .render(p, false, false),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("settings.machine.remove.{}", m.id)),
                            "Remove…",
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector(SharedString::from(format!(
                            "settings.machine.remove.{}",
                            m.id
                        )))
                        .on_click({
                            let machine_id = machine_id.clone();
                            cx.listener(move |view, _ev, window, cx| {
                                let model = view
                                    .model
                                    .sidebar
                                    .iter()
                                    .find(|g| g.machine.id == machine_id)
                                    .map(|g| g.machine.clone());
                                view.open_machine_dialog(
                                    MachineDialogMode::Remove,
                                    model.as_ref(),
                                    window,
                                );
                                cx.notify();
                            })
                        })
                        .render(p, false, false),
                    );
            }
            // Right cluster: status badge + action buttons.
            let right = div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    Badge::new(
                        SharedString::from(format!("settings.machine.status.{}", m.id)),
                        status_label(Some(&m.status)),
                    )
                    .variant(badge_variant(m.tone))
                    .size(ui_kit::primitives::BadgeSize::Sm)
                    .render(p),
                )
                .child(actions);
            let detail = m.detail.clone().unwrap_or_else(|| {
                if m.kind == "local" {
                    "This machine".to_string()
                } else {
                    let joined = [m.target.clone(), m.session.clone()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join(" · ");
                    if joined.is_empty() {
                        "SSH endpoint".to_string()
                    } else {
                        joined
                    }
                }
            });
            let row = div()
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
                                .child(detail),
                        ),
                )
                .child(right);
            group = group.child(row);
        }
        div().flex().flex_col().gap(px(24.0)).child(group)
    }

    /// Uncorrelated `machine_*` frame (`machine_connect`/
    /// `machine_disconnect`) — the TS `sendFrame` calls carry no id;
    /// status changes arrive as machine/snapshot events.
    fn machine_frame(&mut self, frame: serde_json::Value) {
        match &mut self.data {
            DataSource::Live(bridge) => {
                let _ = bridge.send_client_frame(frame);
            }
            // Fixture mounts record the frame verbatim so tests can
            // assert `machine_connect`/`machine_disconnect` dispatch.
            DataSource::Fixture(f) => f.client_frames.push(frame),
        }
    }

    /// `machineUpdate(id, {enabled})` — the dropdown's Enable/Disable
    /// item. Correlated id like every `machine_*` frame; the result is
    /// not dialog-owned so it stays unregistered (failures still land
    /// in `machine_errors` via the bridge).
    fn machine_update_frame(&mut self, machine: String, patch: serde_json::Value) {
        let id = self.next_dialog_id();
        let mut frame = serde_json::json!({
            "type": "machine_update",
            "id": id,
            "machine": machine,
        });
        if let (Some(dst), Some(src)) = (frame.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        self.machine_frame(frame);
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
                    view.persist_save();
                    cx.notify();
                }),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.font_size = (term.font_size + 0.5).min(32.0);
                    view.settings.set_terminal(term);
                    view.persist_save();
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
                        view.persist_save();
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
                    view.persist_save();
                    cx.notify();
                }),
                cx.listener(|view, _ev, _win, cx| {
                    let mut term = view.settings.terminal.clone();
                    term.scrollback_lines = (term.scrollback_lines + 500).min(100_000);
                    view.settings.set_terminal(term);
                    view.persist_save();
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
                    view.persist_save();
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
                        view.persist_save();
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
    /// roles from `src/components/ui/dialog.tsx`. `width` is the
    /// panel width — the list-heavy dialogs (worktrees, git, copy)
    /// need more room than the 420px confirm/rename default.
    fn render_dialog_frame_w(
        &self,
        p: &Palette,
        id: &str,
        title: &str,
        description: Option<String>,
        body_el: impl IntoElement,
        footer: impl IntoElement,
        width: f32,
    ) -> impl IntoElement {
        let panel = div()
            .id(SharedString::from(format!("{id}.panel")))
            .debug_selector({
                let i = id.to_string();
                move || format!("{i}.panel")
            })
            .w(px(width))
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
            .bg(p.overlay_scrim)
            // Same modal occlusion as the other overlays.
            .occlude()
            .child(panel)
    }

    /// The open modal dialog — all eight `DialogState` variants share
    /// one chrome (`render_dialog_frame_w`); each variant contributes
    /// title/description/body/footer/width through `dialog_spec`.
    /// Selectors: `dialog.<kind>.*`.
    fn render_dialog_overlay(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(dialog) = self.dialog.clone() else {
            return div().id("dialog.inactive");
        };
        let spec = self.dialog_spec(&dialog, p, cx);
        let (id, title, description, body, footer, width) = spec;
        let frame_id = format!("dialog.{id}");
        div()
            .id(SharedString::from(frame_id.clone()))
            .debug_selector({
                let i = frame_id.clone();
                move || i.clone()
            })
            .track_focus(&self.dialog_focus)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                view.handle_dialog_key(event, window, cx);
            }))
            .size_full()
            .child(self.render_dialog_frame_w(
                p,
                &frame_id,
                &title,
                description,
                body,
                footer,
                width,
            ))
    }

    /// Per-variant dialog chrome — `(id, title, description, body,
    /// footer, width)`. Bodies/footers are `AnyElement` so every
    /// variant shares the single construction site above.
    #[allow(clippy::type_complexity)]
    fn dialog_spec(
        &self,
        dialog: &DialogState,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> (
        &'static str,
        String,
        Option<String>,
        gpui::AnyElement,
        gpui::AnyElement,
        f32,
    ) {
        match dialog {
            DialogState::ConfirmCloseWorkspace {
                title,
                pane_count,
                ..
            } => {
                let panes = if *pane_count == 1 { "pane" } else { "panes" };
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
                (
                    "confirm",
                    "Close workspace".to_string(),
                    Some(format!(
                        "“{title}” still has {pane_count} {panes}. Closing it ends those sessions on the machine."
                    )),
                    div().into_any_element(),
                    footer.into_any_element(),
                    420.0,
                )
            }
            DialogState::Rename {
                target, value, ..
            } => {
                let footer = dialog_footer(
                    p,
                    cx,
                    "dialog.rename",
                    "Rename",
                    |view, window, cx| view.confirm_dialog(window, cx),
                );
                (
                    "rename",
                    format!("Rename {}", target.kind.noun()),
                    Some(format!(
                        "Shown in the {} list and tab strip.",
                        target.kind.noun()
                    )),
                    Input::new("dialog.rename.input")
                        .value(value.clone())
                        .focused(true)
                        .render(p)
                        .debug_selector(|| "dialog.rename.input".to_string())
                        .into_any_element(),
                    footer,
                    420.0,
                )
            }
            DialogState::Machine(d) => {
                let footer = dialog_footer(
                    p,
                    cx,
                    "dialog.machine",
                    if d.busy { "Working…" } else { d.mode.submit_label() },
                    |view, window, cx| view.confirm_dialog(window, cx),
                );
                let body = self.machine_dialog_body(d, p, cx);
                let description = match d.mode {
                    MachineDialogMode::Remove => Some(format!(
                        "{} — target {}",
                        d.mode.description(),
                        d.machine_target.clone().unwrap_or_default()
                    )),
                    _ => Some(d.mode.description().to_string()),
                };
                (
                    "machine",
                    d.mode.title().to_string(),
                    description,
                    body,
                    footer,
                    420.0,
                )
            }
            DialogState::PaneDetails(d) => {
                let body = self.pane_details_body(d, p);
                (
                    "pane-details",
                    "Pane details".to_string(),
                    Some(format!(
                        "Internal identifiers and diagnostics for {}.",
                        d.pane_id
                    )),
                    body,
                    dialog_footer(p, cx, "dialog.pane-details", "Close", |view, window, cx| {
                        view.cancel_dialog(window, cx)
                    }),
                    520.0,
                )
            }
            DialogState::PaneMessage(d) => {
                let agent_desc = d
                    .agent
                    .clone()
                    .map(|a| format!("Delivered to the {a} agent via agent.prompt."))
                    .unwrap_or_else(|| {
                        "Sent to the pane as text followed by Enter.".to_string()
                    });
                let body = self.pane_message_body(d, p, cx);
                let footer = dialog_footer(
                    p,
                    cx,
                    "dialog.pane-message",
                    if d.sending { "Sending…" } else { "Send" },
                    |view, window, cx| view.confirm_dialog(window, cx),
                );
                (
                    "pane-message",
                    "Send message".to_string(),
                    Some(agent_desc),
                    body,
                    footer,
                    480.0,
                )
            }
            DialogState::PaneCopy(d) => {
                let body = self.pane_copy_body(d, p, cx);
                let (candidates, _) = d.all_candidates();
                let has_candidate = d.selected(&candidates).is_some();
                let footer = if has_candidate {
                    dialog_footer(
                        p,
                        cx,
                        "dialog.pane-copy",
                        "Copy",
                        |view, _window, cx| view.copy_dialog_candidate(_window, cx),
                    )
                } else {
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            Button::new("dialog.pane-copy.cancel", "Cancel")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Sm)
                                .selector("dialog.pane-copy.cancel".to_string())
                                .on_click(cx.listener(|view, _ev, window, cx| {
                                    view.cancel_dialog(window, cx);
                                }))
                                .render(p, false, false),
                        )
                        .child(
                            Button::new("dialog.pane-copy.copy", "Copy")
                                .variant(ButtonVariant::Default)
                                .size(ButtonSize::Sm)
                                .disabled(true)
                                .selector("dialog.pane-copy.copy".to_string())
                                .render(p, false, false),
                        )
                        .into_any_element()
                };
                (
                    "pane-copy",
                    "Copy output".to_string(),
                    Some(format!(
                        "Pick a labeled range for {} and copy it with one action.",
                        d.pane_id
                    )),
                    body,
                    footer,
                    560.0,
                )
            }
            DialogState::Worktrees(d) => {
                let body = self.worktrees_body(d, p, cx);
                let footer = if d.confirm_remove.is_some() {
                    div().into_any_element()
                } else {
                    dialog_footer(p, cx, "dialog.worktrees", "Close", |view, window, cx| {
                        view.cancel_dialog(window, cx)
                    })
                };
                (
                    "worktrees",
                    "Worktrees".to_string(),
                    d.repo_name
                        .clone()
                        .map(|r| format!("Git worktrees of {r}.")),
                    body,
                    footer,
                    560.0,
                )
            }
            DialogState::Git(d) => {
                let body = self.git_body(d, p, cx);
                // Primary footer action follows the active section —
                // Commit/Compare submit, the rest close like the TS
                // surface's implicit dismiss.
                let footer = match d.section {
                    GitSection::Commit | GitSection::Compare => dialog_footer(
                        p,
                        cx,
                        "dialog.git",
                        if d.section == GitSection::Commit {
                            "Commit"
                        } else {
                            "Compare"
                        },
                        |view, window, cx| view.confirm_dialog(window, cx),
                    ),
                    _ => dialog_footer(p, cx, "dialog.git", "Close", |view, window, cx| {
                        view.cancel_dialog(window, cx)
                    }),
                };
                (
                    "git",
                    "Source Control".to_string(),
                    None,
                    body,
                    footer,
                    640.0,
                )
            }
            DialogState::Conversations(d) => {
                let body = self.conversations_body(d, p, cx);
                let footer = dialog_footer(p, cx, "dialog.conversations", "Close", |view, window, cx| {
                    view.cancel_dialog(window, cx)
                });
                (
                    "conversations",
                    "Conversations".to_string(),
                    Some(
                        "Indexed provider transcripts (claude/codex/opencode) from the rebuildup.conversations plugin. Reads go through plugin_call; Index now rescans transcripts on the host and can take a while — it writes only plugin state."
                            .to_string(),
                    ),
                    body,
                    footer,
                    640.0,
                )
            }
            DialogState::Usage(d) => {
                let body = self.usage_body(d, p, cx);
                let footer = dialog_footer(p, cx, "dialog.usage", "Close", |view, window, cx| {
                    view.cancel_dialog(window, cx)
                });
                (
                    "usage",
                    "Usage".to_string(),
                    Some(
                        "Token usage, subscription quota, estimated cost, and quota-vs-measured divergence from the rebuildup.usage plugin. Usage, cost and divergence aggregate the conversations index; estimated cost is a list-price estimate, never a bill."
                            .to_string(),
                    ),
                    body,
                    footer,
                    680.0,
                )
            }
            DialogState::Handoffs(d) => {
                let body = self.handoffs_body(d, p, cx);
                let footer = dialog_footer(p, cx, "dialog.handoffs", "Close", |view, window, cx| {
                    view.cancel_dialog(window, cx)
                });
                (
                    "handoffs",
                    "Handoffs".to_string(),
                    Some(
                        "Handoff and delegation records from the rebuildup.handoff plugin — payload references bound to a source pane/agent generation with a status lifecycle, execution targets, and lineage. execute/delegate/merge-back are offered per host capability behind a confirmation; create stays agent-side (CLI/MCP)."
                            .to_string(),
                    ),
                    body,
                    footer,
                    680.0,
                )
            }
        }
    }

    /* --------------------- dialog bodies (#667) ------------------------ */

    /// Labeled single-line field row — the active Tab field gets the
    /// ring border (the TS `<Input>` focus ring analogue).
    fn dialog_field_row(
        &self,
        p: &Palette,
        id: &str,
        label: &str,
        value: &str,
        index: usize,
        placeholder: &str,
    ) -> impl IntoElement {
        let active = self.dialog_field == index;
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(label.to_string()),
            )
            .child(
                div()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if active { p.ring } else { p.border })
                    .child(
                        Input::new(SharedString::from(id.to_string()))
                            .value(value.to_string())
                            .placeholder(placeholder.to_string())
                            .render(p),
                    ),
            )
    }

    /// `MachineDialog` body — add: label/target/session inputs;
    /// rename: label input; remove: confirmation copy only.
    fn machine_dialog_body(
        &self,
        d: &dialogs::MachineDialog,
        p: &Palette,
        _cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0));
        match d.mode {
            MachineDialogMode::Add => {
                body = body
                    .child(self.dialog_field_row(
                        p,
                        "dialog.machine.label",
                        "Label",
                        &d.label,
                        0,
                        "Work laptop",
                    ))
                    .child(self.dialog_field_row(
                        p,
                        "dialog.machine.target",
                        "Target",
                        &d.target,
                        1,
                        "user@host or ssh config alias",
                    ))
                    .child(self.dialog_field_row(
                        p,
                        "dialog.machine.session",
                        "Session (optional)",
                        &d.session,
                        2,
                        "herdr session name",
                    ));
            }
            MachineDialogMode::Rename => {
                body = body.child(self.dialog_field_row(
                    p,
                    "dialog.machine.label",
                    "Label",
                    &d.label,
                    0,
                    "",
                ));
            }
            MachineDialogMode::Remove => {
                body = body.child(
                    div()
                        .text_size(px(13.0))
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "Remove “{}”{}?",
                            d.machine_label,
                            d.machine_target
                                .clone()
                                .map(|t| format!(" ({t})"))
                                .unwrap_or_default()
                        )),
                );
            }
        }
        if let Some(error) = &d.error {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(error.clone()),
            );
        }
        body.into_any_element()
    }

    /// `PaneDetailsDialog` body — identity fields + process info +
    /// agent explain scalars + recent output, each section degrading
    /// independently like `usePaneDiagnostics`.
    fn pane_details_body(
        &self,
        d: &dialogs::PaneDetailsDialog,
        p: &Palette,
    ) -> gpui::AnyElement {
        let info = &d.info;
        let mut body = div()
            .id("dialog.pane-details.scroll")
            .flex()
            .flex_col()
            .gap(px(12.0))
            .max_h(px(420.0))
            .overflow_y_scroll();
        let mut fields = div().flex().flex_col().gap(px(4.0));
        let rows: Vec<(&str, String)> = vec![
            ("workspace", info.workspace_id.clone().unwrap_or_default()),
            ("tab", info.tab_id.clone().unwrap_or_default()),
            ("pane", d.pane_id.clone()),
            ("terminal", info.terminal_id.clone().unwrap_or_default()),
            (
                "title",
                info.terminal_title_stripped
                    .clone()
                    .or_else(|| info.terminal_title.clone())
                    .or_else(|| info.title.clone())
                    .unwrap_or_default(),
            ),
            ("label", info.label.clone().unwrap_or_default()),
            ("agent", info.agent.clone().unwrap_or_default()),
            ("cwd", info.cwd.clone().unwrap_or_default()),
            (
                "foreground cwd",
                info.foreground_cwd.clone().unwrap_or_default(),
            ),
            (
                "agent session",
                info.agent_session
                    .as_ref()
                    .map(|s| {
                        format!(
                            "{} {}",
                            s.agent.clone().unwrap_or_default(),
                            s.value.clone().unwrap_or_default()
                        )
                        .trim()
                        .to_string()
                    })
                    .unwrap_or_default(),
            ),
            (
                "scroll",
                info.scroll
                    .as_ref()
                    .and_then(|s| s.offset_from_bottom.as_ref())
                    .map(|n| format!("{n} rows above bottom"))
                    .unwrap_or_default(),
            ),
        ];
        for (label, value) in rows {
            if value.is_empty() {
                continue;
            }
            fields = fields.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(96.0))
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(label.to_string()),
                    )
                    .child(div().flex_1().text_size(px(12.0)).child(value)),
            );
        }
        body = body.child(fields);
        body = body.child(
            div()
                .text_size(px(11.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p.muted_foreground)
                .child("PROCESS"),
        );
        match (&d.process_info, &d.process_error) {
            (_, Some(err)) => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(format!("process info unavailable: {err}")),
                );
            }
            (Some(info), None) => {
                let mut any = false;
                if let Some(ref shell) = info.shell_pid {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .font_family("Menlo")
                            .child(format!("shell pid {shell}")),
                    );
                    any = true;
                }
                for proc in info.foreground_processes.as_deref().unwrap_or(&[]) {
                    any = true;
                    let detail = proc
                        .cmdline
                        .clone()
                        .or_else(|| proc.argv.as_ref().map(|a| a.join(" ")))
                        .or_else(|| proc.argv0.clone())
                        .or_else(|| proc.name.clone())
                        .unwrap_or_default();
                    body = body.child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(48.0))
                                    .text_size(px(12.0))
                                    .font_family("Menlo")
                                    .text_color(p.muted_foreground)
                                    .child(
                                        proc.pid
                                            .as_ref()
                                            .map(|n| n.to_string())
                                            .unwrap_or_default(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.0))
                                    .font_family("Menlo")
                                    .child(detail),
                            )
                            .when_some(proc.cwd.clone(), |el, cwd| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(p.muted_foreground)
                                        .child(cwd),
                                )
                            }),
                    );
                }
                if !any {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child("no process info"),
                    );
                }
            }
            (None, None) => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child("loading…"),
                );
            }
        }
        if let Some(explain) = &d.explain {
            if let Some(obj) = explain.as_object() {
                let scalars: Vec<(&String, &serde_json::Value)> = obj
                    .iter()
                    .filter(|(_, v)| v.is_null() || v.is_string() || v.is_number() || v.is_boolean())
                    .collect();
                if !scalars.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.muted_foreground)
                            .child("AGENT"),
                    );
                    for (k, v) in scalars {
                        let text = match v {
                            serde_json::Value::Null => "null".to_string(),
                            serde_json::Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        body = body.child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .w(px(96.0))
                                        .text_size(px(11.0))
                                        .font_family("Menlo")
                                        .text_color(p.muted_foreground)
                                        .child(k.clone()),
                                )
                                .child(div().flex_1().text_size(px(12.0)).child(text)),
                        );
                    }
                }
            }
        }
        if d.is_agent {
            if let Some(output) = &d.recent_output {
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "RECENT OUTPUT{}",
                            if d.output_truncated { " (truncated)" } else { "" }
                        )),
                );
                body = body.child(
                    div()
                        .id("dialog.pane-details.output")
                        .max_h(px(120.0))
                        .overflow_y_scroll()
                        .text_size(px(11.0))
                        .font_family("Menlo")
                        .child(output.clone()),
                );
            }
        }
        body.into_any_element()
    }

    /// `PaneMessageDialog` body — the multiline text field + error.
    fn pane_message_body(
        &self,
        d: &dialogs::PaneMessageDialog,
        p: &Palette,
        _cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut body = div().flex().flex_col().gap(px(10.0));
        body = body.child(
            div()
                .rounded(px(6.0))
                .border_1()
                .border_color(if self.dialog_field == 0 { p.ring } else { p.border })
                .child(
                    Input::new("dialog.pane-message.input")
                        .value(d.text.clone())
                        .placeholder(
                            "Type a message… (Enter for newline, ⌘/Ctrl+Enter to send)".to_string(),
                        )
                        .render(p),
                ),
        );
        if let Some(error) = &d.error {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(error.clone()),
            );
        }
        body.into_any_element()
    }

    /// `PaneCopyDialog` body — notes, candidate rows, pattern inputs,
    /// clean toggle, preview, copy state.
    fn pane_copy_body(
        &self,
        d: &dialogs::PaneCopyDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let (candidates, pattern_status) = d.all_candidates();
        let selected = d.selected(&candidates).cloned();
        let mut body = div()
            .id("dialog.pane-copy.scroll")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .max_h(px(460.0))
            .overflow_y_scroll();
        for note in &d.notes {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(note.clone()),
            );
        }
        if d.pending {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("Loading candidates…"),
            );
        }
        if let Some(text) = pattern_status.text() {
            body = body.child(
                div()
                    .id("dialog.pane-copy.pattern-status")
                    .debug_selector(|| "dialog.pane-copy.pattern-status".to_string())
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(text),
            );
        }
        if !candidates.is_empty() {
            let mut list = div().flex().flex_col().gap(px(2.0));
            for c in &candidates {
                let is_sel = selected.as_ref().map(|s| s.id.as_str()) == Some(c.id.as_str());
                let cid = c.id.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("dialog.pane-copy.candidate.{cid}")))
                        .debug_selector({
                            let id = cid.clone();
                            move || format!("dialog.pane-copy.candidate.{id}")
                        })
                        .rounded(px(6.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .cursor_pointer()
                        .when(is_sel, |el| el.bg(p.accent))
                        .on_click(cx.listener({
                            let cid = cid.clone();
                            move |view, _ev, _win, cx| {
                                if let Some(DialogState::PaneCopy(d)) = &mut view.dialog {
                                    d.selected_id = Some(cid.clone());
                                }
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.0))
                                        .font_weight(if is_sel {
                                            gpui::FontWeight::MEDIUM
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .child(c.label.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(p.muted_foreground)
                                        .child(match c.source {
                                            report_copy::CandidateSource::Transcript => "transcript",
                                            report_copy::CandidateSource::AgentRead => "agent.read",
                                            report_copy::CandidateSource::Scrollback => "scrollback",
                                        }),
                                )
                                .when(c.estimate, |el| {
                                    el.child(
                                        Badge::new(
                                            SharedString::from(format!("est.{cid}")),
                                            "estimate",
                                        )
                                        .variant(BadgeVariant::Warning)
                                        .size(ui_kit::primitives::BadgeSize::Sm)
                                        .render(p),
                                    )
                                }),
                        )
                        .when(!c.notes.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(p.muted_foreground)
                                    .child(c.notes.join(" · ")),
                            )
                        }),
                );
            }
            body = body.child(list);
        }
        body = body
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child("CUSTOM RANGE (start / end regex)"),
            )
            .child(self.dialog_field_row(
                p,
                "dialog.pane-copy.start",
                "Start pattern",
                &d.start_pattern,
                0,
                "e.g. ^== RESULTS ==$",
            ))
            .child(self.dialog_field_row(
                p,
                "dialog.pane-copy.end",
                "End pattern",
                &d.end_pattern,
                1,
                "e.g. ^== DONE ==$",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(
                            "dialog.pane-copy.clean",
                            if d.clean { "Clean copy: on" } else { "Clean copy: off" },
                        )
                        .variant(if d.clean {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .pressed(d.clean)
                        .selector("dialog.pane-copy.clean".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            if let Some(DialogState::PaneCopy(d)) = &mut view.dialog {
                                d.clean = !d.clean;
                            }
                            cx.notify();
                        }))
                        .render(p, false, false),
                    )
                    .when_some(selected.clone(), |el, c| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground)
                                .child(format!(
                                    "{} chars",
                                    d.display_text(&c).chars().count()
                                )),
                        )
                    }),
            );
        if let Some(c) = &selected {
            let preview = d.display_text(c);
            body = body.child(
                div()
                    .id("dialog.pane-copy.preview")
                    .debug_selector(|| "dialog.pane-copy.preview".to_string())
                    .max_h(px(140.0))
                    .overflow_y_scroll()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p.border)
                    .p(px(8.0))
                    .font_family("Menlo")
                    .text_size(px(11.0))
                    .child(preview),
            );
        }
        match &d.copy_state {
            dialogs::CopyState::Idle => {}
            dialogs::CopyState::Copied => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.success)
                        .child("Copied to clipboard."),
                );
            }
            dialogs::CopyState::Error(e) => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("Copy failed: {e}")),
                );
            }
        }
        body.into_any_element()
    }

    /// `WorktreesSurface` body — list phase, entries with
    /// open/remove, the create form, and the nested remove confirm.
    fn worktrees_body(
        &self,
        d: &dialogs::WorktreesDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut body = div()
            .id("dialog.worktrees.scroll")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .max_h(px(460.0))
            .overflow_y_scroll();
        if let Some(err) = &d.error {
            body = body.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(err.clone()),
            );
        }
        if let Some(confirm) = &d.confirm_remove {
            let title = dialogs::WorktreesDialog::entry_title(&confirm.entry);
            let mut cbody = div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .child(format!("Remove worktree “{title}”?")),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(confirm.entry.path.clone().unwrap_or_default()),
                );
            cbody = cbody.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(
                            "dialog.worktrees.force",
                            if confirm.force { "Force: on" } else { "Force: off" },
                        )
                        .variant(if confirm.force {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .pressed(confirm.force)
                        .selector("dialog.worktrees.force".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            if let Some(DialogState::Worktrees(d)) = &mut view.dialog {
                                if let Some(c) = &mut d.confirm_remove {
                                    c.force = !c.force;
                                }
                            }
                            cx.notify();
                        }))
                        .render(p, false, false),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child("delete even with uncommitted changes"),
                    ),
            );
            cbody = cbody.child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        Button::new("dialog.worktrees.confirm-cancel", "Cancel")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Sm)
                            .selector("dialog.worktrees.confirm-cancel".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                if let Some(DialogState::Worktrees(d)) = &mut view.dialog {
                                    d.confirm_remove = None;
                                }
                                cx.notify();
                            }))
                            .render(p, false, false),
                    )
                    .child(
                        Button::new("dialog.worktrees.confirm-remove", "Remove")
                            .variant(ButtonVariant::Destructive)
                            .size(ButtonSize::Sm)
                            .disabled(d.busy.is_some())
                            .selector("dialog.worktrees.confirm-remove".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                view.worktrees_confirm_remove(_win, cx);
                            }))
                            .render(p, false, false),
                    ),
            );
            return cbody.into_any_element();
        }
        match d.phase {
            dialogs::WorktreesPhase::Loading => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child("Loading worktrees…"),
                );
            }
            dialogs::WorktreesPhase::Failed => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!(
                            "worktree.list failed: {}",
                            d.list_error.clone().unwrap_or_default()
                        )),
                );
            }
            dialogs::WorktreesPhase::Ready => {
                if d.list_params.is_none() {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child("Not a git repository — no worktrees to list."),
                    );
                } else if d.entries.is_empty() {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child("No worktrees found."),
                    );
                } else {
                    for entry in d.entries.clone() {
                        let title = dialogs::WorktreesDialog::entry_title(&entry);
                        let removable = dialogs::WorktreesDialog::removable(&entry);
                        let path = entry.path.clone().unwrap_or_default();
                        let mut row = div()
                            .id(SharedString::from(format!("dialog.worktrees.entry.{path}")))
                            .debug_selector({
                                let id = path.clone();
                                move || format!("dialog.worktrees.entry.{id}")
                            })
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(p.muted_foreground)
                                            .child(path.clone()),
                                    ),
                            );
                        if let Some(params) = d.open_params(&entry) {
                            let busy_key = format!("open:{path}");
                            let is_busy = d.busy.as_deref() == Some(busy_key.as_str());
                            row = row.child(
                                Button::new(
                                    SharedString::from(format!("dialog.worktrees.open.{path}")),
                                    if entry.open_workspace_id.is_some() {
                                        "Focus"
                                    } else {
                                        "Open"
                                    },
                                )
                                .variant(ButtonVariant::Outline)
                                .size(ButtonSize::Xs)
                                .disabled(d.busy.is_some())
                                .selector(SharedString::from(format!(
                                    "dialog.worktrees.open.{path}"
                                )))
                                .on_click(cx.listener({
                                    let params = params.clone();
                                    let busy_key = busy_key.clone();
                                    move |view, _ev, _win, cx| {
                                        view.worktrees_open_entry(params.clone(), busy_key.clone(), cx);
                                    }
                                }))
                                .render(p, is_busy, false),
                            );
                        }
                        if removable {
                            let entry_clone = entry.clone();
                            row = row.child(
                                Button::new(
                                    SharedString::from(format!("dialog.worktrees.remove.{path}")),
                                    "Remove…",
                                )
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Xs)
                                .disabled(d.busy.is_some())
                                .selector(SharedString::from(format!(
                                    "dialog.worktrees.remove.{path}"
                                )))
                                .on_click(cx.listener(move |view, _ev, _win, cx| {
                                    if let Some(DialogState::Worktrees(d)) = &mut view.dialog {
                                        d.confirm_remove = Some(
                                            dialogs::WorktreeRemoveConfirm {
                                                entry: entry_clone.clone(),
                                                force: false,
                                            },
                                        );
                                    }
                                    cx.notify();
                                }))
                                .render(p, false, false),
                            );
                        }
                        body = body.child(row);
                    }
                }
            }
        }
        if !d.branch.is_empty() || !d.base.is_empty() || !d.label.is_empty() || d.phase == dialogs::WorktreesPhase::Ready {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child("NEW WORKTREE"),
            );
            body = body
                .child(self.dialog_field_row(
                    p,
                    "dialog.worktrees.branch",
                    "Branch (optional)",
                    &d.branch,
                    0,
                    "new-branch",
                ))
                .child(self.dialog_field_row(
                    p,
                    "dialog.worktrees.base",
                    "Base (optional)",
                    &d.base,
                    1,
                    "main",
                ))
                .child(self.dialog_field_row(
                    p,
                    "dialog.worktrees.label",
                    "Label (optional)",
                    &d.label,
                    2,
                    "My worktree",
                ))
                .child(
                    Button::new("dialog.worktrees.create", "Create worktree")
                        .variant(ButtonVariant::Default)
                        .size(ButtonSize::Sm)
                        .disabled(d.create_disabled())
                        .selector("dialog.worktrees.create".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.worktrees_create(cx);
                        }))
                        .render(p, false, false),
                );
        }
        body.into_any_element()
    }

    /// `GitSurface` changes+commit body — status line, grouped file
    /// list with stage/unstage, selected-file diff, commit form.
    /// History/compare/sync/PR sections are a documented remainder.
    fn git_body(
        &self,
        d: &dialogs::GitDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut body = div()
            .id("dialog.git.scroll")
            .flex()
            .flex_col()
            .gap(px(10.0))
            .max_h(px(480.0))
            .overflow_y_scroll();
        if let Some(err) = &d.mutation.error {
            body = body.child(
                div()
                    .id("dialog.git.error")
                    .debug_selector(|| "dialog.git.error".to_string())
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(err.clone()),
            );
        }
        if let Some(notice) = &d.mutation.notice {
            body = body.child(
                div()
                    .id("dialog.git.notice")
                    .debug_selector(|| "dialog.git.notice".to_string())
                    .text_size(px(12.0))
                    .text_color(p.success)
                    .child(notice.clone()),
            );
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.muted_foreground)
                        .child("STATUS"),
                )
                .child(
                    Button::new("dialog.git.refresh", "Refresh")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector("dialog.git.refresh".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.git_refresh(cx);
                        }))
                        .render(p, false, false),
                ),
        );
        match &d.status {
            GitStatusState::Loading => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child("loading…"),
                );
            }
            GitStatusState::Ready(s) => {
                let mut line = if s.branch.name.is_empty() {
                    "(detached)".to_string()
                } else {
                    s.branch.name.clone()
                };
                if let (Some(ahead), Some(behind)) = (s.branch.ahead, s.branch.behind) {
                    if ahead != 0.0 || behind != 0.0 {
                        line.push_str(&format!(" · ↑{ahead} ↓{behind}"));
                    }
                }
                if let Some(up) = &s.branch.upstream {
                    line.push_str(&format!(" · {up}"));
                }
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .font_family("Menlo")
                        .child(line),
                );
                let counts = format!(
                    "{} staged · {} unstaged · {} untracked · {} conflicted",
                    s.changes.staged, s.changes.unstaged, s.changes.untracked, s.changes.conflicted
                );
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(counts),
                );
                if s.linked_worktree() {
                    body = body.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child("linked worktree"),
                    );
                }
            }
            GitStatusState::Unavailable { reason, detail } => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(format!("{}: {detail}", reason.label())),
                );
            }
            GitStatusState::RepoError { code, detail } => {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(format!("{}: {detail}", git::repo_error_label(code))),
                );
            }
        }
        // `ToggleGroup` section switcher — all six `SECTIONS` render;
        // a broken status disables them and hides the section body
        // (`sectionsDisabled`, issue #417/#480).
        let sections_disabled = d.sections_disabled();
        let mut tabs = div().flex().flex_wrap().gap(px(2.0));
        for section in GitSection::ALL {
            let active = d.section == section;
            tabs = tabs.child(
                Button::new(
                    SharedString::from(format!("dialog.git.section.{}", section.id())),
                    section.label(),
                )
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Xs)
                .disabled(sections_disabled)
                .pressed(active)
                .selector(SharedString::from(format!(
                    "dialog.git.section.{}",
                    section.id()
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.git_select_section(section, cx);
                }))
                .render(p, false, false),
            );
        }
        body = body.child(tabs);
        if !sections_disabled {
            match d.section {
                GitSection::History => {
                    body = body.child(self.git_history_section(d, p, cx));
                }
                GitSection::Compare => {
                    body = body.child(self.git_compare_section(d, p, cx));
                }
                GitSection::Sync => {
                    body = body.child(self.git_sync_section(d, p, cx));
                }
                GitSection::Prs => {
                    body = body.child(self.git_prs_section(d, p, cx));
                }
                _ => {}
            }
        }
        // Changes/Commit keep their original inline blocks below,
        // gated to their section.
        if d.section == GitSection::Changes {
        let files_supported = d.supports("files");
        if files_supported != Some(true) {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(match &d.cap {
                        GitCapState::Probing => "probing git plugin capability…".to_string(),
                        GitCapState::Failed => {
                            "git plugin unavailable — install/enable herdr-plugins.git".to_string()
                        }
                        GitCapState::Ready(_) => {
                            "git plugin does not advertise the files command".to_string()
                        }
                    }),
            );
        }
        if files_supported == Some(true) {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child("CHANGES"),
            );
            match &d.files {
                GitFilesState::Idle | GitFilesState::Loading => {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child("loading files…"),
                    );
                }
                GitFilesState::Error(e) => {
                    body = body.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.destructive)
                            .child(format!("files unavailable: {e}")),
                    );
                }
                GitFilesState::Ready(files) => {
                    if files.files.is_empty() {
                        body = body.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.muted_foreground)
                                .child("No changes"),
                        );
                    } else {
                        let can_stage = d.supports_mutation("stage");
                        let can_unstage = d.supports_mutation("unstage");
                        if can_stage == Some(true) || can_unstage == Some(true) {
                            let mut bar = div().flex().gap(px(6.0));
                            if can_stage == Some(true) {
                                bar = bar.child(
                                    Button::new("dialog.git.stage-all", "Stage all")
                                        .variant(ButtonVariant::Outline)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.mutation.busy)
                                        .selector("dialog.git.stage-all".to_string())
                                        .on_click(cx.listener(|view, _ev, _win, cx| {
                                            view.git_stage_paths(true, vec![], false);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                );
                            }
                            if can_unstage == Some(true) {
                                bar = bar.child(
                                    Button::new("dialog.git.unstage-all", "Unstage all")
                                        .variant(ButtonVariant::Outline)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.mutation.busy)
                                        .selector("dialog.git.unstage-all".to_string())
                                        .on_click(cx.listener(|view, _ev, _win, cx| {
                                            view.git_stage_paths(true, vec![], true);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                );
                            }
                            body = body.child(bar);
                        }
                        for group in git::FileGroup::ORDER {
                            let entries: Vec<&git::GitFileEntry> = files
                                .files
                                .iter()
                                .filter(|f| f.group() == group)
                                .collect();
                            if entries.is_empty() {
                                continue;
                            }
                            body = body.child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(p.muted_foreground)
                                    .child(format!("{} ({})", group.label(), entries.len())),
                            );
                            for entry in entries {
                                let selected =
                                    d.selected_path.as_deref() == Some(entry.path.as_str());
                                let path = entry.path.clone();
                                let mut row = div()
                                    .id(SharedString::from(format!("dialog.git.file.{path}")))
                                    .debug_selector({
                                        let id = path.clone();
                                        move || format!("dialog.git.file.{id}")
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(6.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .when(selected, |el| el.bg(p.accent))
                                    .on_click(cx.listener({
                                        let path = path.clone();
                                        move |view, _ev, _win, cx| {
                                            view.git_select_file(path.clone(), cx);
                                        }
                                    }))
                                    .child(
                                        div()
                                            .w(px(28.0))
                                            .text_size(px(11.0))
                                            .font_family("Menlo")
                                            .text_color(p.muted_foreground)
                                            .child(entry.status_letters()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(px(12.0))
                                            .font_family("Menlo")
                                            .child(entry.label()),
                                    );
                                if group != git::FileGroup::Conflicted
                                    && group != git::FileGroup::Staged
                                    && d.supports_mutation("stage") == Some(true)
                                {
                                    let fpath = path.clone();
                                    row = row.child(
                                        Button::new(
                                            SharedString::from(format!("dialog.git.stage.{path}")),
                                            "+",
                                        )
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.mutation.busy)
                                        .selector(SharedString::from(format!(
                                            "dialog.git.stage.{path}"
                                        )))
                                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                                            view.git_stage_paths(false, vec![fpath.clone()], false);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                    );
                                }
                                if group == git::FileGroup::Staged
                                    && d.supports_mutation("unstage") == Some(true)
                                {
                                    let fpath = path.clone();
                                    row = row.child(
                                        Button::new(
                                            SharedString::from(format!("dialog.git.unstage.{path}")),
                                            "−",
                                        )
                                        .variant(ButtonVariant::Ghost)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.mutation.busy)
                                        .selector(SharedString::from(format!(
                                            "dialog.git.unstage.{path}"
                                        )))
                                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                                            view.git_stage_paths(false, vec![fpath.clone()], true);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                    );
                                }
                                body = body.child(row);
                            }
                        }
                    }
                }
            }
        }
        if d.supports("diff") == Some(true) {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child("DIFF"),
            );
            if d.selected_path.is_none() {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child("Select a file to preview its diff."),
                );
            } else {
                body = body.child(
                    div()
                        .flex()
                        .gap(px(4.0))
                        .child(
                            Button::new(
                                "dialog.git.scope-unstaged",
                                if d.diff_staged { "Unstaged" } else { "Unstaged ✓" },
                            )
                            .variant(if !d.diff_staged {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Outline
                            })
                            .size(ButtonSize::Xs)
                            .pressed(!d.diff_staged)
                            .selector("dialog.git.scope-unstaged".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                view.git_toggle_diff_scope(false, cx);
                            }))
                            .render(p, false, false),
                        )
                        .child(
                            Button::new(
                                "dialog.git.scope-staged",
                                if d.diff_staged { "Staged ✓" } else { "Staged" },
                            )
                            .variant(if d.diff_staged {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Outline
                            })
                            .size(ButtonSize::Xs)
                            .pressed(d.diff_staged)
                            .selector("dialog.git.scope-staged".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                view.git_toggle_diff_scope(true, cx);
                            }))
                            .render(p, false, false),
                        ),
                );
                match &d.diff {
                    GitDiffState::Idle | GitDiffState::Loading => {
                        body = body.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.muted_foreground)
                                .child("loading diff…"),
                        );
                    }
                    GitDiffState::Error(e) => {
                        body = body.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.destructive)
                                .child(format!("diff unavailable: {e}")),
                        );
                    }
                    GitDiffState::Ready(diff) => {
                        body = body.child(
                            div()
                                .id("dialog.git.diff")
                                .debug_selector(|| "dialog.git.diff".to_string())
                                .max_h(px(160.0))
                                .overflow_y_scroll()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p.border)
                                .p(px(8.0))
                                .font_family("Menlo")
                                .text_size(px(11.0))
                                .child(if diff.text.is_empty() {
                                    "(empty diff)".to_string()
                                } else {
                                    diff.text.clone()
                                }),
                        );
                    }
                }
            }
        }
        } // end Changes section
        if d.section == GitSection::Commit {
            if d.supports_mutation("commit") == Some(true) {
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p.muted_foreground)
                    .child("COMMIT"),
            );
            body = body
                .child(
                    div()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(if self.dialog_field == 0 { p.ring } else { p.border })
                        .child(
                            Input::new("dialog.git.message")
                                .value(d.message.clone())
                                .placeholder(
                                    "Commit message (⌘/Ctrl+Enter to commit)".to_string(),
                                )
                                .render(p),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            Button::new(
                                "dialog.git.allow-empty",
                                if d.allow_empty {
                                    "Allow empty: on"
                                } else {
                                    "Allow empty: off"
                                },
                            )
                            .variant(if d.allow_empty {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Outline
                            })
                            .size(ButtonSize::Xs)
                            .pressed(d.allow_empty)
                            .selector("dialog.git.allow-empty".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                if let Some(DialogState::Git(d)) = &mut view.dialog {
                                    d.allow_empty = !d.allow_empty;
                                }
                                cx.notify();
                            }))
                            .render(p, false, false),
                        )
                );
            } else if let Some(note) =
                git_capability_note(d, d.supports_mutation("commit"))
            {
                body = body.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(note),
                );
            }
        }
        body.into_any_element()
    }

    /* ----------------- #685: section bodies (TS ports) ----------------- */

    /// One muted note line — `SurfaceNote`/`SurfaceEmpty` text role.
    fn git_note(&self, text: String, p: &Palette) -> gpui::AnyElement {
        div()
            .text_size(px(12.0))
            .text_color(p.muted_foreground)
            .child(text)
            .into_any_element()
    }

    /// Labeled mono input bound to `dialog_field` index `index` — the
    /// active field gets the ring border (dialog_field_row analogue,
    /// compact variant for the git sections).
    fn git_field_input(
        &self,
        id: &str,
        value: &str,
        index: usize,
        p: &Palette,
        placeholder: &str,
    ) -> gpui::AnyElement {
        div()
            .flex_1()
            .min_w(px(80.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(if self.dialog_field == index { p.ring } else { p.border })
            .child(
                Input::new(SharedString::from(id.to_string()))
                    .value(value.to_string())
                    .placeholder(placeholder.to_string())
                    .render(p),
            )
            .into_any_element()
    }

    /// `HistorySection` — `LOG_LIMITS` segmented select, `Load more`
    /// pagination and the commit rows (`sha7 subject author · rel`).
    fn git_history_section(
        &self,
        d: &dialogs::GitDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div().flex().flex_col().gap(px(8.0));
        if let Some(note) = git_capability_note(d, d.supports("log")) {
            return el.child(self.git_note(note, p)).into_any_element();
        }
        let mut bar = div().flex().items_center().gap(px(4.0));
        for limit in git::LOG_LIMITS {
            let active = d.history.limit == limit;
            bar = bar.child(
                Button::new(
                    SharedString::from(format!("dialog.git.history.limit.{limit}")),
                    limit.to_string(),
                )
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Xs)
                .pressed(active)
                .selector(SharedString::from(format!(
                    "dialog.git.history.limit.{limit}"
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.git_history_set_limit(limit, cx);
                }))
                .render(p, false, false),
            );
        }
        if d.history.has_more {
            bar = bar.child(
                Button::new("dialog.git.history.more", "Load more")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .disabled(d.history.loading_more)
                    .selector("dialog.git.history.more".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.git_history_load_more(cx);
                    }))
                    .render(p, false, false),
            );
        }
        el = el.child(bar);
        if let Some(error) = &d.history.error {
            el = el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(format!("history unavailable: {error}")),
            );
        } else if d.history.loading && d.history.commits.is_empty() {
            el = el.child(self.git_note("loading history…".to_string(), p));
        } else if d.history.loaded
            && !d.history.loading
            && d.history.commits.is_empty()
        {
            el = el.child(self.git_note("No commits".to_string(), p));
        }
        let mut list = div()
            .id("dialog.git.history.list")
            .debug_selector(|| "dialog.git.history.list".to_string())
            .flex()
            .flex_col()
            .gap(px(2.0))
            .max_h(px(320.0))
            .overflow_y_scroll();
        for commit in &d.history.commits {
            let sha: String = commit.sha.chars().take(7).collect();
            let rel = git::relative_time(commit.author.date.as_deref());
            let when = if rel.is_empty() {
                String::new()
            } else {
                format!(" · {rel}")
            };
            list = list.child(
                div()
                    .flex()
                    .items_baseline()
                    .gap(px(8.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .child(
                        div()
                            .w(px(56.0))
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .font_family("Menlo")
                            .text_color(p.muted_foreground)
                            .child(sha),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_size(px(12.0))
                            .child(commit.subject.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .text_color(p.muted_foreground)
                            .child(format!("{}{}", commit.author.name, when)),
                    ),
            );
        }
        el.child(list).into_any_element()
    }

    /// `CompareSection` — base/head inputs + Compare button, then the
    /// range/stat/files/patch result blocks.
    fn git_compare_section(
        &self,
        d: &dialogs::GitDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div().flex().flex_col().gap(px(8.0));
        if let Some(note) = git_capability_note(d, d.supports("compare")) {
            return el.child(self.git_note(note, p)).into_any_element();
        }
        let loading = matches!(d.compare.state, GitCompareState::Loading);
        el = el.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(self.git_field_input(
                    "dialog.git.compare.base",
                    &d.compare.base,
                    0,
                    p,
                    "base (default: upstream)",
                ))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(p.muted_foreground)
                        .child("…"),
                )
                .child(self.git_field_input(
                    "dialog.git.compare.head",
                    &d.compare.head,
                    1,
                    p,
                    "head (default: HEAD)",
                ))
                .child(
                    Button::new("dialog.git.compare.run", "Compare")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Xs)
                        .disabled(loading)
                        .selector("dialog.git.compare.run".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.git_compare_run(cx);
                        }))
                        .render(p, false, false),
                ),
        );
        match &d.compare.state {
            GitCompareState::Idle => {}
            GitCompareState::Loading => {
                el = el.child(self.git_note("comparing…".to_string(), p));
            }
            GitCompareState::Error(error) => {
                el = el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("compare unavailable: {error}")),
                );
            }
            GitCompareState::Ready(result) => {
                let base = result.base.clone().unwrap_or_else(|| "…".to_string());
                let head = result.head.clone().unwrap_or_else(|| "…".to_string());
                let mut meta = format!("{base}…{head}");
                if result.ahead.is_some() || result.behind.is_some() {
                    meta.push_str(&format!(
                        " · {} ahead / {} behind",
                        result.ahead.unwrap_or(0.0) as i64,
                        result.behind.unwrap_or(0.0) as i64,
                    ));
                }
                if let Some(merge_base) = &result.merge_base {
                    let short: String = merge_base.chars().take(7).collect();
                    meta.push_str(&format!(" · merge-base {short}"));
                }
                el = el.child(
                    div()
                        .text_size(px(11.0))
                        .font_family("Menlo")
                        .text_color(p.muted_foreground)
                        .child(meta),
                );
                if let Some(stat) = result.stat.as_ref().filter(|s| !s.trim().is_empty()) {
                    el = el.child(
                        div()
                            .id("dialog.git.compare.stat")
                            .debug_selector(|| "dialog.git.compare.stat".to_string())
                            .max_h(px(160.0))
                            .overflow_y_scroll()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p.border)
                            .p(px(8.0))
                            .font_family("Menlo")
                            .text_size(px(10.0))
                            .child(stat.clone()),
                    );
                }
                if !result.files.is_empty() {
                    let mut files = div()
                        .id("dialog.git.compare.files")
                        .debug_selector(|| "dialog.git.compare.files".to_string())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .max_h(px(160.0))
                        .overflow_y_scroll();
                    for file in &result.files {
                        let label = match &file.old_path {
                            Some(old) => format!("{old} → {}", file.path),
                            None => file.path.clone(),
                        };
                        files = files.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(6.0))
                                .py(px(2.0))
                                .child(
                                    div()
                                        .w(px(40.0))
                                        .flex_shrink_0()
                                        .text_size(px(10.0))
                                        .font_family("Menlo")
                                        .text_color(p.muted_foreground)
                                        .child(file.status.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(11.0))
                                        .font_family("Menlo")
                                        .child(label),
                                ),
                        );
                    }
                    el = el.child(files);
                }
                if let Some(patch) = result.patch.as_ref().filter(|s| !s.trim().is_empty()) {
                    if result.patch_truncated {
                        let note = match result.patch_bytes {
                            Some(bytes) => format!(
                                "patch truncated at {bytes} bytes — narrow the range to see the rest"
                            ),
                            None => "patch truncated — narrow the range to see the rest".to_string(),
                        };
                        el = el.child(self.git_note(note, p));
                    }
                    el = el.child(
                        div()
                            .id("dialog.git.compare.patch")
                            .debug_selector(|| "dialog.git.compare.patch".to_string())
                            .max_h(px(288.0))
                            .overflow_y_scroll()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p.border)
                            .p(px(8.0))
                            .font_family("Menlo")
                            .text_size(px(10.0))
                            .child(patch.clone()),
                    );
                } else if result.files.is_empty() {
                    el = el.child(self.git_note("No differences".to_string(), p));
                }
            }
        }
        el.into_any_element()
    }

    /// `SyncSection` — Branch / Upstream / Remotes blocks, each with
    /// its own capability gate and `useGitMutation` feedback.
    fn git_sync_section(
        &self,
        d: &dialogs::GitDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div().flex().flex_col().gap(px(12.0));

        /* ---- Branch block ---- */
        if let Some(note) = git_capability_note(d, d.supports_mutation("branch")) {
            el = el.child(self.git_note(note, p));
        } else {
            let mut block = div().flex().flex_col().gap(px(6.0));
            let mut title = div()
                .flex()
                .items_baseline()
                .gap(px(6.0))
                .child(git_block_title("Branch", p));
            if let Some(branch) = d.current_branch() {
                title = title.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("current: {branch}")),
                );
            }
            block = block.child(title);
            let busy = d.sync.create_mut.busy || d.sync.switch_mut.busy;
            // create row — field 0 + switch-after toggle + Create
            block = block.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.git_field_input(
                        "dialog.git.sync.create-name",
                        &d.sync.create_name,
                        0,
                        p,
                        "new branch name",
                    ))
                    .child(
                        Button::new(
                            "dialog.git.sync.switch-after",
                            if d.sync.switch_after_create {
                                "switch after create: on"
                            } else {
                                "switch after create: off"
                            },
                        )
                        .variant(if d.sync.switch_after_create {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .pressed(d.sync.switch_after_create)
                        .selector("dialog.git.sync.switch-after".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            if let Some(DialogState::Git(d)) = &mut view.dialog {
                                d.sync.switch_after_create = !d.sync.switch_after_create;
                            }
                            cx.notify();
                        }))
                        .render(p, false, false),
                    )
                    .child(
                        Button::new("dialog.git.sync.branch-create", "Create")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Xs)
                            .disabled(busy || d.sync.create_name.trim().is_empty())
                            .selector("dialog.git.sync.branch-create".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                let name = match &view.dialog {
                                    Some(DialogState::Git(d)) => d.sync.create_name.trim().to_string(),
                                    _ => String::new(),
                                };
                                let switch_to = match &view.dialog {
                                    Some(DialogState::Git(d)) => d.sync.switch_after_create,
                                    _ => false,
                                };
                                if !name.is_empty() {
                                    view.git_branch_action("create", &name, switch_to);
                                }
                                cx.notify();
                            }))
                            .render(p, false, false),
                    ),
            );
            block = block.child(git_feedback_lines(&d.sync.create_mut, p));
            // switch row — field 1 + Switch
            block = block.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.git_field_input(
                        "dialog.git.sync.switch-name",
                        &d.sync.switch_name,
                        1,
                        p,
                        "branch to switch to",
                    ))
                    .child(
                        Button::new("dialog.git.sync.branch-switch", "Switch")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Xs)
                            .disabled(busy || d.sync.switch_name.trim().is_empty())
                            .selector("dialog.git.sync.branch-switch".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                let name = match &view.dialog {
                                    Some(DialogState::Git(d)) => d.sync.switch_name.trim().to_string(),
                                    _ => String::new(),
                                };
                                if !name.is_empty() {
                                    view.git_branch_action("switch", &name, false);
                                }
                                cx.notify();
                            }))
                            .render(p, false, false),
                    ),
            );
            block = block.child(git_feedback_lines(&d.sync.switch_mut, p));
            el = el.child(block);
        }

        /* ---- Upstream block ---- */
        if let Some(note) = git_capability_note(d, d.supports_mutation("upstream")) {
            el = el.child(self.git_note(note, p));
        } else {
            let mut block = div().flex().flex_col().gap(px(6.0));
            let mut title = div()
                .flex()
                .items_baseline()
                .gap(px(6.0))
                .child(git_block_title("Upstream", p));
            if let Some(upstream) = d.current_upstream() {
                title = title.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("current: {upstream}")),
                );
            }
            block = block.child(title);
            block = block.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.git_field_input(
                        "dialog.git.sync.upstream",
                        &d.sync.upstream_ref,
                        2,
                        p,
                        "e.g. origin/main",
                    ))
                    .child(
                        Button::new("dialog.git.sync.upstream-set", "Set upstream")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Xs)
                            .disabled(d.sync.upstream_mut.busy || d.sync.upstream_ref.trim().is_empty())
                            .selector("dialog.git.sync.upstream-set".to_string())
                            .on_click(cx.listener(|view, _ev, _win, cx| {
                                let upstream = match &view.dialog {
                                    Some(DialogState::Git(d)) => d.sync.upstream_ref.trim().to_string(),
                                    _ => String::new(),
                                };
                                if !upstream.is_empty() {
                                    view.git_upstream_set(&upstream);
                                }
                                cx.notify();
                            }))
                            .render(p, false, false),
                    ),
            );
            block = block.child(git_feedback_lines(&d.sync.upstream_mut, p));
            el = el.child(block);
        }

        /* ---- Remotes block ---- */
        let remote_read = d.supports("remote");
        let fetch_mut = d.supports_mutation("fetch");
        let push_mut = d.supports_mutation("push");
        let remotes_supported = if remote_read == Some(true)
            || fetch_mut == Some(true)
            || push_mut == Some(true)
        {
            Some(true)
        } else if remote_read.is_none() || fetch_mut.is_none() || push_mut.is_none() {
            None
        } else {
            Some(false)
        };
        if let Some(note) = git_capability_note(d, remotes_supported) {
            el = el.child(self.git_note(note, p));
        } else {
            let can_list = remote_read == Some(true);
            let can_fetch = fetch_mut == Some(true);
            let can_push = push_mut == Some(true);
            let mut block = div().flex().flex_col().gap(px(8.0));
            let mut title = div()
                .flex()
                .items_center()
                .justify_between()
                .child(git_block_title("Remotes", p));
            if can_list {
                title = title.child(
                    Button::new("dialog.git.sync.remotes-reload", "Reload")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .disabled(matches!(d.sync.remotes, GitRemoteState::Loading))
                        .selector("dialog.git.sync.remotes-reload".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.git_remote_reload(cx);
                        }))
                        .render(p, false, false),
                );
            }
            block = block.child(title);
            if can_list {
                match &d.sync.remotes {
                    GitRemoteState::Idle => {}
                    GitRemoteState::Loading => {
                        block = block.child(self.git_note("loading remotes…".to_string(), p));
                    }
                    GitRemoteState::Error(error) => {
                        block = block.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(p.destructive)
                                .child(format!("remotes unavailable: {error}")),
                        );
                    }
                    GitRemoteState::Ready(remotes) => {
                        if remotes.remotes.is_empty() {
                            block = block.child(self.git_note("No remotes configured".to_string(), p));
                        } else {
                            let mut list = div()
                                .id("dialog.git.sync.remotes")
                                .debug_selector(|| "dialog.git.sync.remotes".to_string())
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .max_h(px(128.0))
                                .overflow_y_scroll();
                            for remote in &remotes.remotes {
                                list = list.child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(8.0))
                                        .px(px(6.0))
                                        .py(px(2.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .font_family("Menlo")
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .child(remote.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .text_size(px(11.0))
                                                .font_family("Menlo")
                                                .text_color(p.muted_foreground)
                                                .child(remote.url.clone()),
                                        )
                                        .when(remote.push_url != remote.url, |el| {
                                            el.child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .text_size(px(10.0))
                                                    .font_family("Menlo")
                                                    .text_color(p.muted_foreground)
                                                    .child(format!("push: {}", remote.push_url)),
                                            )
                                        }),
                                );
                            }
                            block = block.child(list);
                        }
                    }
                }
            }
            if can_fetch {
                block = block.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(self.git_field_input(
                                    "dialog.git.sync.fetch-remote",
                                    &d.sync.fetch_remote,
                                    3,
                                    p,
                                    "remote (default)",
                                ))
                                .child(
                                    Button::new(
                                        "dialog.git.sync.prune",
                                        if d.sync.prune { "prune: on" } else { "prune: off" },
                                    )
                                    .variant(if d.sync.prune {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .size(ButtonSize::Xs)
                                    .pressed(d.sync.prune)
                                    .selector("dialog.git.sync.prune".to_string())
                                    .on_click(cx.listener(|view, _ev, _win, cx| {
                                        if let Some(DialogState::Git(d)) = &mut view.dialog {
                                            d.sync.prune = !d.sync.prune;
                                        }
                                        cx.notify();
                                    }))
                                    .render(p, false, false),
                                )
                                .child(
                                    Button::new("dialog.git.sync.fetch", "Fetch")
                                        .variant(ButtonVariant::Secondary)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.sync.fetch_mut.busy)
                                        .selector("dialog.git.sync.fetch".to_string())
                                        .on_click(cx.listener(|view, _ev, _win, cx| {
                                            view.git_remote_action(false);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                ),
                        )
                        .child(git_feedback_lines(&d.sync.fetch_mut, p)),
                );
            }
            if can_push {
                block = block.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(self.git_field_input(
                                    "dialog.git.sync.push-remote",
                                    &d.sync.push_remote,
                                    4,
                                    p,
                                    "remote (default)",
                                ))
                                .child(self.git_field_input(
                                    "dialog.git.sync.refspec",
                                    &d.sync.refspec,
                                    5,
                                    p,
                                    "refspec (optional)",
                                ))
                                .child(
                                    Button::new("dialog.git.sync.push", "Push")
                                        .variant(ButtonVariant::Secondary)
                                        .size(ButtonSize::Xs)
                                        .disabled(d.sync.push_mut.busy)
                                        .selector("dialog.git.sync.push".to_string())
                                        .on_click(cx.listener(|view, _ev, _win, cx| {
                                            view.git_remote_action(true);
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    Button::new(
                                        "dialog.git.sync.set-upstream",
                                        if d.sync.set_upstream {
                                            "set upstream: on"
                                        } else {
                                            "set upstream: off"
                                        },
                                    )
                                    .variant(if d.sync.set_upstream {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .size(ButtonSize::Xs)
                                    .pressed(d.sync.set_upstream)
                                    .selector("dialog.git.sync.set-upstream".to_string())
                                    .on_click(cx.listener(|view, _ev, _win, cx| {
                                        if let Some(DialogState::Git(d)) = &mut view.dialog {
                                            d.sync.set_upstream = !d.sync.set_upstream;
                                        }
                                        cx.notify();
                                    }))
                                    .render(p, false, false),
                                )
                                .child(
                                    Button::new(
                                        "dialog.git.sync.force-lease",
                                        if d.sync.force_with_lease {
                                            "force with lease: on"
                                        } else {
                                            "force with lease: off"
                                        },
                                    )
                                    .variant(if d.sync.force_with_lease {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .size(ButtonSize::Xs)
                                    .pressed(d.sync.force_with_lease)
                                    .selector("dialog.git.sync.force-lease".to_string())
                                    .on_click(cx.listener(|view, _ev, _win, cx| {
                                        if let Some(DialogState::Git(d)) = &mut view.dialog {
                                            d.sync.force_with_lease = !d.sync.force_with_lease;
                                        }
                                        cx.notify();
                                    }))
                                    .render(p, false, false),
                                ),
                        )
                        .child(git_feedback_lines(&d.sync.push_mut, p)),
                );
            }
            el = el.child(block);
        }
        el.into_any_element()
    }

    /// `ForgeSection` — branch status, PR list (+filters), the
    /// collapsible create form and the selected PR detail. Reads gate
    /// on `commands.pr`, create on `mutation_commands.pr`.
    fn git_prs_section(
        &self,
        d: &dialogs::GitDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div().flex().flex_col().gap(px(12.0));
        if let Some(note) = git_capability_note(d, d.supports("pr")) {
            return el.child(self.git_note(note, p)).into_any_element();
        }

        /* ---- Current branch ---- */
        let mut status_block = div().flex().flex_col().gap(px(6.0));
        let mut status_title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(git_block_title("Current branch", p));
        status_title = status_title.child(
            Button::new("dialog.git.pr.status-reload", "Reload")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Xs)
                .disabled(matches!(d.pr.status, GitPrStatusState::Loading))
                .selector("dialog.git.pr.status-reload".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.git_pr_reload_status(cx);
                }))
                .render(p, false, false),
        );
        status_block = status_block.child(status_title);
        match &d.pr.status {
            GitPrStatusState::Idle => {}
            GitPrStatusState::Loading => {
                status_block =
                    status_block.child(self.git_note("loading branch status…".to_string(), p));
            }
            GitPrStatusState::Error(error) => {
                status_block = status_block.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("status unavailable: {error}")),
                );
            }
            GitPrStatusState::Ready(status) => {
                let mut row = div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_family("Menlo")
                            .child(status.branch.clone()),
                    );
                if status.detached {
                    row = row.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(p.muted_foreground)
                            .child("detached"),
                    );
                }
                if let Some(repo) = status.base.repo.as_ref() {
                    row = row.child(
                        div()
                            .text_size(px(10.0))
                            .font_family("Menlo")
                            .text_color(p.muted_foreground)
                            .child(repo.clone()),
                    );
                }
                status_block = status_block.child(row);
                match &status.pr {
                    Some(pr) => {
                        let mut pr_row = div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_family("Menlo")
                                    .text_color(p.muted_foreground)
                                    .child(format!("#{}", pr.number)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(12.0))
                                    .child(pr.title.clone()),
                            );
                        pr_row = pr_row.child(self.git_pr_badges(&pr.state, pr.is_draft, p));
                        pr_row = pr_row.child(
                            Button::new("dialog.git.pr.view-branch", "View")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Xs)
                                .selector("dialog.git.pr.view-branch".to_string())
                                .on_click(cx.listener(|view, _ev, _win, cx| {
                                    view.git_pr_view_branch(cx);
                                }))
                                .render(p, false, false),
                        );
                        status_block = status_block.child(pr_row);
                    }
                    None => {
                        status_block = status_block
                            .child(self.git_note("no open PR for this branch".to_string(), p));
                    }
                }
            }
        }
        el = el.child(status_block);

        /* ---- Pull requests ---- */
        let mut list_block = div().flex().flex_col().gap(px(6.0));
        let mut list_title = div()
            .flex()
            .items_center()
            .justify_between()
            .child(git_block_title("Pull requests", p));
        list_title = list_title.child(
            Button::new("dialog.git.pr.list-reload", "Reload")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Xs)
                .disabled(matches!(d.pr.list, GitPrListState::Loading))
                .selector("dialog.git.pr.list-reload".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.git_pr_reload_list(cx);
                }))
                .render(p, false, false),
        );
        list_block = list_block.child(list_title);
        // state filter segmented control
        let mut filters = div().flex().items_center().gap(px(4.0));
        for filter in dialogs::GitPrListFilter::ALL {
            let active = d.pr.list_filter == filter;
            filters = filters.child(
                Button::new(
                    SharedString::from(format!("dialog.git.pr.filter.{}", filter.as_str())),
                    filter.label(),
                )
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Xs)
                .pressed(active)
                .selector(SharedString::from(format!(
                    "dialog.git.pr.filter.{}",
                    filter.as_str()
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.git_pr_set_filter(filter, cx);
                }))
                .render(p, false, false),
            );
        }
        list_block = list_block.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(filters)
                .child(self.git_field_input(
                    "dialog.git.pr.head-filter",
                    &d.pr.head_filter,
                    1,
                    p,
                    "head branch (optional)",
                )),
        );
        list_block = list_block.child(self.git_field_input(
            "dialog.git.pr.repo",
            &d.pr.repo,
            0,
            p,
            "repo override owner/name (optional)",
        ));
        match &d.pr.list {
            GitPrListState::Idle => {}
            GitPrListState::Loading => {
                list_block =
                    list_block.child(self.git_note("loading pull requests…".to_string(), p));
            }
            GitPrListState::Error(error) => {
                list_block = list_block.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("list unavailable: {error}")),
                );
            }
            GitPrListState::Ready(list) => {
                if list.prs.is_empty() {
                    list_block =
                        list_block.child(self.git_note("No pull requests".to_string(), p));
                } else {
                    let mut rows = div()
                        .id("dialog.git.pr.list")
                        .debug_selector(|| "dialog.git.pr.list".to_string())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .max_h(px(224.0))
                        .overflow_y_scroll();
                    for pr in &list.prs {
                        let selected = d.pr.selected == Some(pr.number);
                        let number = pr.number;
                        rows = rows.child(
                            div()
                                .id(SharedString::from(format!(
                                    "dialog.git.pr.row.{number}"
                                )))
                                .debug_selector({
                                    let n = number;
                                    move || format!("dialog.git.pr.row.{n}")
                                })
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .when(selected, |el| el.bg(p.accent))
                                .on_click(cx.listener(move |view, _ev, _win, cx| {
                                    view.git_pr_select(number, cx);
                                }))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .font_family("Menlo")
                                        .text_color(p.muted_foreground)
                                        .child(format!("#{number}")),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(px(12.0))
                                        .child(pr.title.clone()),
                                )
                                .child(self.git_pr_badges(&pr.state, pr.is_draft, p))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .font_family("Menlo")
                                        .text_color(p.muted_foreground)
                                        .child(format!(
                                            "{}→{}",
                                            pr.head_ref_name, pr.base_ref_name
                                        )),
                                ),
                        );
                    }
                    list_block = list_block.child(rows);
                }
            }
        }
        el = el.child(list_block);

        /* ---- New pull request ---- */
        match d.supports_mutation("pr") {
            Some(true) => {
                let mut create_block = div().flex().flex_col().gap(px(6.0));
                let mut create_title = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(git_block_title("New pull request", p));
                create_title = create_title.child(
                    Button::new("dialog.git.pr.create-toggle", "Toggle form")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector("dialog.git.pr.create-toggle".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            if let Some(DialogState::Git(d)) = &mut view.dialog {
                                d.pr.show_create = !d.pr.show_create;
                            }
                            cx.notify();
                        }))
                        .render(p, false, false),
                );
                create_block = create_block.child(create_title);
                if d.pr.show_create {
                    create_block = create_block
                        .child(
                            div()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if self.dialog_field == 2 {
                                    p.ring
                                } else {
                                    p.border
                                })
                                .child(
                                    Input::new("dialog.git.pr.create-title")
                                        .value(d.pr.create_title.clone())
                                        .placeholder("Title (required)".to_string())
                                        .render(p),
                                ),
                        )
                        .child(
                            div()
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(if self.dialog_field == 3 {
                                    p.ring
                                } else {
                                    p.border
                                })
                                .child(
                                    Input::new("dialog.git.pr.create-body")
                                        .value(d.pr.create_body.clone())
                                        .placeholder("Body (optional)".to_string())
                                        .render(p),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(self.git_field_input(
                                    "dialog.git.pr.create-base",
                                    &d.pr.create_base,
                                    4,
                                    p,
                                    "base branch",
                                ))
                                .child(self.git_field_input(
                                    "dialog.git.pr.create-head",
                                    &d.pr.create_head,
                                    5,
                                    p,
                                    "head branch",
                                ))
                                .child(
                                    Button::new(
                                        "dialog.git.pr.create-draft",
                                        if d.pr.create_draft {
                                            "draft: on"
                                        } else {
                                            "draft: off"
                                        },
                                    )
                                    .variant(if d.pr.create_draft {
                                        ButtonVariant::Secondary
                                    } else {
                                        ButtonVariant::Outline
                                    })
                                    .size(ButtonSize::Xs)
                                    .pressed(d.pr.create_draft)
                                    .selector("dialog.git.pr.create-draft".to_string())
                                    .on_click(cx.listener(|view, _ev, _win, cx| {
                                        if let Some(DialogState::Git(d)) = &mut view.dialog {
                                            d.pr.create_draft = !d.pr.create_draft;
                                        }
                                        cx.notify();
                                    }))
                                    .render(p, false, false),
                                )
                                .child(
                                    Button::new("dialog.git.pr.create", "Create PR")
                                        .variant(ButtonVariant::Secondary)
                                        .size(ButtonSize::Xs)
                                        .disabled(!d.can_create_pr())
                                        .selector("dialog.git.pr.create".to_string())
                                        .on_click(cx.listener(|view, _ev, _win, cx| {
                                            view.git_pr_create();
                                            cx.notify();
                                        }))
                                        .render(p, false, false),
                                ),
                        )
                        .child(git_feedback_lines(&d.pr.create_mut, p));
                }
                el = el.child(create_block);
            }
            None => {}
            Some(false) => {
                el = el.child(self.git_note(
                    "not supported by this plugin version (pr create)".to_string(),
                    p,
                ));
            }
        }

        /* ---- Selected PR detail ---- */
        let mut detail_block = div().flex().flex_col().gap(px(6.0));
        let detail_title = match d.pr.selected {
            Some(number) => format!("PR #{number}"),
            None => "Pull request".to_string(),
        };
        detail_block = detail_block.child(git_block_title(&detail_title, p));
        match d.pr.selected {
            None => {
                detail_block = detail_block
                    .child(self.git_note("Select a pull request to view it".to_string(), p));
            }
            Some(_) => match &d.pr.view {
                GitPrViewState::Idle | GitPrViewState::Loading => {
                    detail_block = detail_block
                        .child(self.git_note("loading pull request…".to_string(), p));
                }
                GitPrViewState::Error(error) => {
                    detail_block = detail_block.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.destructive)
                            .child(format!("view unavailable: {error}")),
                    );
                }
                GitPrViewState::Ready(view) => {
                    let matches_selection = d.pr.selected == Some(view.pr.number);
                    if matches_selection {
                        detail_block = self.git_pr_detail(&view.pr, p, detail_block);
                    }
                }
            },
        }
        el = el.child(detail_block);
        el.into_any_element()
    }

    /// `prBadge` — draft + state chips as muted text badges.
    fn git_pr_badges(
        &self,
        state: &str,
        is_draft: bool,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div().flex().items_center().gap(px(4.0));
        if is_draft {
            el = el.child(
                div()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child("draft"),
            );
        }
        if !state.is_empty() {
            el = el.child(
                div()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(state.to_lowercase()),
            );
        }
        el.into_any_element()
    }

    /// `PrViewDetail` — number/title/badges, meta line, url, body,
    /// checks and reviews for the selected PR.
    fn git_pr_detail(
        &self,
        pr: &git::GitPrView,
        p: &Palette,
        mut block: gpui::Div,
    ) -> gpui::Div {
        block = block.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_family("Menlo")
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(format!("#{}", pr.number)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(pr.title.clone()),
                )
                .child(self.git_pr_badges(&pr.state, pr.is_draft, p)),
        );

        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(login) = pr.author.login.as_ref() {
            meta_parts.push(format!("@{login}"));
        }
        meta_parts.push(format!("{} → {}", pr.head_ref_name, pr.base_ref_name));
        if pr.additions.is_some() || pr.deletions.is_some() {
            let mut stats = format!(
                "+{} −{}",
                pr.additions.unwrap_or(0.0) as i64,
                pr.deletions.unwrap_or(0.0) as i64
            );
            if let Some(files) = pr.changed_files {
                stats.push_str(&format!(" · {} files", files as i64));
            }
            meta_parts.push(stats);
        }
        if let Some(mergeable) = &pr.mergeable {
            meta_parts.push(format!("mergeable: {mergeable}"));
        }
        if let Some(status) = &pr.merge_state_status {
            meta_parts.push(status.clone());
        }
        if let Some(decision) = &pr.review_decision {
            meta_parts.push(format!("review: {decision}"));
        }
        block = block.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.0))
                .text_size(px(10.0))
                .text_color(p.muted_foreground)
                .child(meta_parts.join("  ")),
        );
        if !pr.url.is_empty() {
            block = block.child(
                div()
                    .text_size(px(10.0))
                    .font_family("Menlo")
                    .text_color(p.muted_foreground)
                    .child(pr.url.clone()),
            );
        }
        if !pr.body.trim().is_empty() {
            block = block.child(
                div()
                    .id("dialog.git.pr.body")
                    .debug_selector(|| "dialog.git.pr.body".to_string())
                    .max_h(px(192.0))
                    .overflow_y_scroll()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p.border)
                    .p(px(8.0))
                    .font_family("Menlo")
                    .text_size(px(10.0))
                    .child(pr.body.clone()),
            );
        }
        if pr.body_truncated {
            block = block.child(self.git_note("body truncated at 8000 chars".to_string(), p));
        }
        if !pr.checks.is_empty() || pr.checks_truncated {
            block = block.child(git_block_title("Checks", p));
            if pr.checks_truncated {
                block = block.child(self.git_note("check list truncated".to_string(), p));
            }
            let mut checks = div().flex().flex_col().gap(px(2.0));
            for check in &pr.checks {
                checks = checks.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .px(px(4.0))
                        .text_size(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(check.name.clone().unwrap_or_else(|| "check".to_string())),
                        )
                        .child(
                            div()
                                .text_color(p.muted_foreground)
                                .child(
                                    check
                                        .conclusion
                                        .clone()
                                        .or_else(|| check.status.clone())
                                        .unwrap_or_default(),
                                ),
                        ),
                );
            }
            block = block.child(checks);
        }
        if !pr.reviews.is_empty() {
            block = block.child(git_block_title("Reviews", p));
            let mut reviews = div().flex().flex_col().gap(px(2.0));
            for review in &pr.reviews {
                reviews = reviews.child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .px(px(4.0))
                        .text_size(px(10.0))
                        .child(
                            div()
                                .child(review.author.clone().unwrap_or_else(|| "unknown".to_string())),
                        )
                        .child(
                            div()
                                .text_color(p.muted_foreground)
                                .child(review.state.clone().unwrap_or_default()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(p.muted_foreground)
                                .child(git::relative_time(review.submitted_at.as_deref())),
                        ),
                );
            }
            block = block.child(reviews);
        }
        block
    }

    /// `pr list` state-filter change — applies immediately like the
    /// TS `loadList` dep on `listState`.
    fn git_pr_set_filter(&mut self, filter: dialogs::GitPrListFilter, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        if d.section != GitSection::Prs || d.pr.list_filter == filter {
            return;
        }
        d.pr.list_filter = filter;
        d.pr.list = GitPrListState::Loading;
        let (machine, pane_id, head, repo) = (
            d.machine.clone(),
            d.pane_id.clone(),
            d.pr.head_filter.clone(),
            d.pr.repo.clone(),
        );
        self.issue_git_pr_list(&machine, &pane_id, filter, &head, &repo);
        cx.notify();
    }

    /* ------------- conversations surface body (#716, TS port) ----------- */

    /// `BadgeVariant` for the session status badge — the TS
    /// `sessionStatus` mapping (`ok`→ok, `missing`→warning,
    /// `error`→error, else neutral).
    fn conversations_status_badge(status: &str) -> BadgeVariant {
        match conversations::session_status_variant(status) {
            "success" => BadgeVariant::Success,
            "warning" => BadgeVariant::Warning,
            "error" => BadgeVariant::Error,
            _ => BadgeVariant::Secondary,
        }
    }

    /// `ConversationsSurface` body — header actions (Index now /
    /// Refresh), the `SearchPanel`, status notes and the session rows
    /// with paged history and `show` detail. Pure projection of
    /// `ConversationsSurface.tsx`; all async truth lives in
    /// `ConversationsStore`/`ConversationsDialog`.
    fn conversations_body(
        &self,
        d: &ConversationsDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let machine = d.machine.clone();
        let now = self.conversations_now_ms();
        let cap = self.conversations.capability_lookup(&machine, now);
        let can_index = conversations::supports_mutation(cap, "index") == Some(true);
        let can_show = conversations::supports(cap, "show") == Some(true);
        let refreshing = self.conversations.is_refreshing(&machine);

        let mut body = div()
            .id("dialog.conversations.scroll")
            .debug_selector(|| "dialog.conversations.scroll".to_string())
            .flex()
            .flex_col()
            .gap(px(8.0))
            .max_h(px(520.0))
            .overflow_y_scroll();

        // Header actions — `SurfacePanelHeader` actions: Index now
        // (capability-gated, busy label) + Refresh.
        let mut actions = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(4.0));
        if can_index {
            actions = actions.child(
                Button::new("dialog.conversations.index", "Index now")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .disabled(d.index_busy)
                    .selector("dialog.conversations.index".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.conversations_index(cx);
                    }))
                    .render(p, false, false),
            );
        }
        actions = actions.child(
            Button::new(
                "dialog.conversations.refresh",
                if refreshing { "Refreshing…" } else { "Refresh" },
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Xs)
            .disabled(refreshing)
            .selector("dialog.conversations.refresh".to_string())
            .on_click(cx.listener(|view, _ev, _win, cx| {
                view.conversations_refresh(cx);
            }))
            .render(p, false, false),
        );
        body = body.child(actions);

        body = body.child(self.conversations_search_panel(d, p, cx));

        let state = self.conversations.state(&machine);
        let status = state.and_then(|s| s.status.as_ref());
        let sessions: &[conversations::ConversationsSession] =
            state.map(|s| s.sessions.as_slice()).unwrap_or(&[]);

        if matches!(status, Some(conversations::ConversationsMachineStatus::Loading))
            && sessions.is_empty()
        {
            body = body.child(self.git_note("Loading conversations…".to_string(), p));
        }
        if let Some(conversations::ConversationsMachineStatus::Unavailable { reason, detail }) =
            status
        {
            let mut note = conversations::unavailable_label(*reason).to_string();
            if let Some(detail) = detail {
                note.push_str(" — ");
                note.push_str(detail);
            }
            if !sessions.is_empty() {
                note.push_str(" (showing last known sessions)");
            }
            body = body.child(self.git_note(note, p));
        }
        if matches!(status, Some(conversations::ConversationsMachineStatus::Ready { .. }))
            && sessions.is_empty()
        {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("No indexed sessions".to_string()),
                    )
                    .child(self.git_note(
                        "Run Index now to scan provider transcripts.".to_string(),
                        p,
                    )),
            );
        }

        let mut list = div()
            .id("dialog.conversations.sessions")
            .debug_selector(|| "dialog.conversations.sessions".to_string())
            .flex()
            .flex_col()
            .gap(px(4.0));
        for session in sessions {
            list = list.child(self.conversations_session_row(d, session, can_show, p, cx));
        }
        if !sessions.is_empty() {
            body = body.child(list);
        }
        body.into_any_element()
    }

    /// `SearchPanel` — the query input (dialog field 0; Enter submits
    /// through `confirm_dialog`), the Search button, paged results and
    /// the `restarted_sessions` note.
    fn conversations_search_panel(
        &self,
        d: &ConversationsDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .pb(px(6.0))
            .border_b_1()
            .border_color(p.border);
        let query = d.search.query.clone();
        let disabled = d.search.loading || query.trim().is_empty();
        el = el.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(if self.dialog_field == 0 { p.ring } else { p.border })
                        .child(
                            Input::new("dialog.conversations.search")
                                .value(query.clone())
                                .placeholder("Search indexed transcripts…".to_string())
                                .render(p),
                        ),
                )
                .child(
                    Button::new("dialog.conversations.search.submit", "Search")
                        .variant(if disabled {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Default
                        })
                        .size(ButtonSize::Sm)
                        .disabled(disabled)
                        .selector("dialog.conversations.search.submit".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.conversations_search_submit(cx);
                        }))
                        .render(p, false, false),
                ),
        );
        if let Some(error) = &d.search.error {
            el = el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(format!("search failed: {error}")),
            );
        }
        if let Some(searched) = &d.search.searched {
            let mut results = div().flex().flex_col().gap(px(2.0));
            let all: Vec<&conversations::ConversationsSearchResult> = d
                .search
                .pages
                .iter()
                .flat_map(|pg| pg.results.iter())
                .collect();
            if all.is_empty() && !d.search.loading {
                results = results.child(self.git_note(
                    format!("no matches for \"{searched}\""),
                    p,
                ));
            }
            for (index, result) in all.iter().enumerate() {
                results = results.child(self.conversations_search_row(result, index, p));
            }
            let last = d.search.pages.last();
            if let Some(last) = last {
                if last.has_more && last.next_cursor.is_some() {
                    results = results.child(
                        div().child(
                            Button::new("dialog.conversations.search.more", "Load more")
                                .variant(ButtonVariant::Ghost)
                                .size(ButtonSize::Xs)
                                .disabled(d.search.loading_more)
                                .selector("dialog.conversations.search.more".to_string())
                                .on_click(cx.listener(|view, _ev, _win, cx| {
                                    view.conversations_search_more(cx);
                                }))
                                .render(p, false, false),
                        ),
                    );
                }
                if !last.restarted_sessions.is_empty() {
                    results = results.child(self.git_note(
                        format!(
                            "restarted sessions (log rewritten): {}",
                            last.restarted_sessions.join(", ")
                        ),
                        p,
                    ));
                }
            }
            el = el.child(results);
        }
        el.into_any_element()
    }

    /// `SearchResultRow` — session key, type, time, summary and the
    /// matched-field chips.
    fn conversations_search_row(
        &self,
        result: &conversations::ConversationsSearchResult,
        index: usize,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut row = div()
            .id(SharedString::from(format!(
                "dialog.conversations.search.row.{index}"
            )))
            .debug_selector(move || {
                format!("dialog.conversations.search.row.{index}")
            })
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .text_size(px(12.0))
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(160.0))
                    .truncate()
                    .font_family("Menlo")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(result.session_key.clone()),
            );
        if let Some(t) = &result.event_type {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(t.clone()),
            );
        }
        row = row.child(
            div()
                .flex_shrink_0()
                .text_color(p.muted_foreground)
                .child(conversations::format_time(result.timestamp.as_deref())),
        );
        let summary = match &result.event {
            Some(event) => conversations::event_summary(event),
            None => result.event_id.clone().unwrap_or_else(|| "—".to_string()),
        };
        row = row.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_color(p.muted_foreground)
                .child(summary),
        );
        for field in &result.matched_fields {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(field.clone()),
            );
        }
        row.into_any_element()
    }

    /// `SessionRow` — the bordered disclosure row: chevron, provider,
    /// session id, cwd/event-count/last-event/pane meta line and the
    /// stale/status/transcript badges. Expanded renders the paged
    /// `SessionHistory` below.
    fn conversations_session_row(
        &self,
        d: &ConversationsDialog,
        session: &conversations::ConversationsSession,
        can_show: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let expanded = d.expanded.contains(&session.key);
        let pane_id = session
            .identity
            .as_ref()
            .and_then(|i| i.pane_id.clone())
            .or_else(|| session.live.as_ref().and_then(|l| l.pane_id.clone()));
        let mut row = div()
            .id(SharedString::from(format!(
                "dialog.conversations.session.{}",
                session.key
            )))
            .debug_selector({
                let k = session.key.clone();
                move || format!("dialog.conversations.session.{k}")
            })
            .flex()
            .flex_col()
            .rounded(px(6.0))
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .id(SharedString::from(format!(
                        "dialog.conversations.session.toggle.{}",
                        session.key
                    )))
                    .debug_selector({
                        let k = session.key.clone();
                        move || format!("dialog.conversations.session.toggle.{k}")
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.accent.opacity(0.5)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .text_color(p.muted_foreground)
                            .child(if expanded { "▾" } else { "▸" }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.0))
                                            .text_color(p.muted_foreground)
                                            .child(session.provider.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child(session.session_id.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .text_size(px(10.0))
                                    .text_color(p.muted_foreground)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate()
                                            .child(
                                                session
                                                    .cwd
                                                    .clone()
                                                    .unwrap_or_else(|| "unknown cwd".to_string()),
                                            ),
                                    )
                                    .child(format!(
                                        "{} event{}",
                                        session
                                            .event_count
                                            .map(|n| format!("{}", n as i64))
                                            .unwrap_or_else(|| "?".to_string()),
                                        if session.event_count == Some(1.0) {
                                            ""
                                        } else {
                                            "s"
                                        }
                                    ))
                                    .child(format!(
                                        "last {}",
                                        conversations::format_time(
                                            session.last_event_at.as_deref()
                                        )
                                    ))
                                    .when_some(pane_id.clone(), |el, pid| {
                                        el.child(pid)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .children(self.conversations_session_badges(session, p)),
                    )
                    .on_click(cx.listener({
                        let key = session.key.clone();
                        move |view, _ev, _win, cx| {
                            view.conversations_toggle_session(key.clone(), cx);
                        }
                    })),
            );
        if expanded {
            row = row.child(self.conversations_history(d, session, can_show, p, cx));
        }
        row.into_any_element()
    }

    /// The session row's trailing badges — `stale` (warning, reason in
    /// the label like the TS `title` fallback), non-ok status, and
    /// `transcript missing`.
    fn conversations_session_badges(
        &self,
        session: &conversations::ConversationsSession,
        p: &Palette,
    ) -> Vec<gpui::AnyElement> {
        let mut badges = Vec::new();
        if session.stale {
            let label = match &session.stale_reason {
                Some(reason) if !reason.is_empty() => format!("stale: {reason}"),
                _ => "stale".to_string(),
            };
            badges.push(
                Badge::new(
                    SharedString::from(format!("dialog.conversations.badge.stale.{}", session.key)),
                    label,
                )
                .variant(BadgeVariant::Warning)
                .size(BadgeSize::Sm)
                .render(p)
                .into_any_element(),
            );
        }
        if session.status != "ok" {
            let label = match &session.error {
                Some(err) if !err.is_empty() => format!("{}: {err}", session.status),
                _ => session.status.clone(),
            };
            badges.push(
                Badge::new(
                    SharedString::from(format!(
                        "dialog.conversations.badge.status.{}",
                        session.key
                    )),
                    label,
                )
                .variant(Self::conversations_status_badge(&session.status))
                .size(BadgeSize::Sm)
                .render(p)
                .into_any_element(),
            );
        }
        if session.transcript_present == Some(false) {
            badges.push(
                Badge::new(
                    SharedString::from(format!(
                        "dialog.conversations.badge.transcript.{}",
                        session.key
                    )),
                    "transcript missing",
                )
                .variant(BadgeVariant::Secondary)
                .size(BadgeSize::Sm)
                .render(p)
                .into_any_element(),
            );
        }
        badges
    }

    /// `SessionHistory` — the expanded session's paged event log:
    /// loading/error/empty notes, event rows (each expandable into
    /// `show` detail when the capability advertises it), `Load more`
    /// and the page notes line.
    fn conversations_history(
        &self,
        d: &ConversationsDialog,
        session: &conversations::ConversationsSession,
        can_show: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .px(px(8.0))
            .pb(px(8.0))
            .pt(px(2.0));
        let hist = d.histories.get(&session.key);
        let requested = hist.map(|h| h.requested).unwrap_or(false);
        let pages: &[conversations::ConversationsHistoryPage] =
            hist.map(|h| h.pages.as_slice()).unwrap_or(&[]);
        let error = hist.and_then(|h| h.error.as_deref());
        let loading_more = hist.map(|h| h.loading_more).unwrap_or(false);

        if !requested || (pages.is_empty() && error.is_none()) {
            return el
                .child(self.git_note("Loading history…".to_string(), p))
                .into_any_element();
        }
        if error.is_some() && pages.is_empty() {
            return el
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("history failed: {}", error.unwrap_or_default())),
                )
                .into_any_element();
        }
        let events_present = pages
            .last()
            .and_then(|pg| pg.events_present)
            .or(session.events_present);
        let mut list = div()
            .id(SharedString::from(format!(
                "dialog.conversations.history.{}",
                session.key
            )))
            .flex()
            .flex_col()
            .gap(px(1.0));
        if events_present == Some(false) {
            let mut note = "no event log on disk".to_string();
            if session.status != "ok" {
                note.push_str(&format!(
                    " (status: {}{})",
                    session.status,
                    session
                        .error
                        .as_deref()
                        .map(|e| format!(" — {e}"))
                        .unwrap_or_default()
                ));
            }
            list = list.child(self.git_note(note, p));
        } else {
            let mut any = false;
            for page in pages {
                for (index, event) in page.events.iter().enumerate() {
                    any = true;
                    let key = event
                        .event_id
                        .clone()
                        .unwrap_or_else(|| format!("{}-{index}", session.key));
                    list = list.child(self.conversations_event_row(
                        d,
                        session,
                        event,
                        &key,
                        can_show,
                        p,
                        cx,
                    ));
                }
            }
            if !any {
                list = list.child(self.git_note("no events".to_string(), p));
            }
        }
        if let Some(error) = error {
            el = el.child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.destructive)
                    .child(format!("load failed: {error}")),
            );
        }
        let last = pages.last();
        let loaded: usize = pages.iter().map(|pg| pg.events.len()).sum();
        if let Some(last) = last {
            if last.has_more && last.next_cursor.is_some() {
                el = el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .child(
                            Button::new(
                                SharedString::from(format!(
                                    "dialog.conversations.history.more.{}",
                                    session.key
                                )),
                                if loading_more { "Loading…" } else { "Load more" },
                            )
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Xs)
                            .disabled(loading_more)
                            .selector(SharedString::from(format!(
                                "dialog.conversations.history.more.{}",
                                session.key
                            )))
                            .on_click(cx.listener({
                                let key = session.key.clone();
                                move |view, _ev, _win, cx| {
                                    view.conversations_history_more(key.clone(), cx);
                                }
                            }))
                            .render(p, false, false),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(p.muted_foreground)
                                .child(format!(
                                    "{loaded} event{} loaded",
                                    if loaded == 1 { "" } else { "s" }
                                )),
                        ),
                );
            }
            if last.malformed_lines > 0.0 || last.duplicates_skipped > 0.0 {
                el = el.child(self.git_note(
                    format!(
                        "page notes: {} malformed line{} skipped, {} duplicate{} dropped",
                        last.malformed_lines as i64,
                        if last.malformed_lines == 1.0 { "" } else { "s" },
                        last.duplicates_skipped as i64,
                        if last.duplicates_skipped == 1.0 { "" } else { "s" }
                    ),
                    p,
                ));
            }
        }
        el.child(list).into_any_element()
    }

    /// `EventRow` (+ `ShowableEventRow`): type, turn index, sidechain/
    /// error badges, timestamp, summary and model. When `can_show` and
    /// the event carries a stable `show_ref` the row is a disclosure
    /// button toggling the `show` detail.
    fn conversations_event_row(
        &self,
        d: &ConversationsDialog,
        session: &conversations::ConversationsSession,
        event: &conversations::ConversationsEvent,
        row_key: &str,
        can_show: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let show_ref = if can_show {
            conversations::show_ref(event)
        } else {
            None
        };
        let detail_key = show_ref
            .as_deref()
            .map(|r| conversations::show_key(&session.key, r));
        let open = detail_key
            .as_ref()
            .map(|k| d.open_shows.contains(k))
            .unwrap_or(false);

        let mut row = div()
            .id(SharedString::from(format!(
                "dialog.conversations.event.{row_key}"
            )))
            .debug_selector({
                let k = row_key.to_string();
                move || format!("dialog.conversations.event.{k}")
            })
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(4.0))
            .text_size(px(12.0));
        if show_ref.is_some() {
            row = row.cursor_pointer().hover(move |s| s.bg(p.accent.opacity(0.5)));
            row = row.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(if open { "▾" } else { "▸" }),
            );
        }
        row = row
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(event.event_type.clone()),
            )
            .when_some(event.turn_index, |el, n| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(format!("t{}", n as i64)),
                )
            })
            .when(event.sidechain, |el| {
                el.child(
                    Badge::new(
                        SharedString::from(format!("dialog.conversations.event.sidechain.{row_key}")),
                        "sidechain",
                    )
                    .variant(BadgeVariant::Secondary)
                    .size(BadgeSize::Sm)
                    .render(p)
                    .into_any_element(),
                )
            })
            .when(event.is_error == Some(true), |el| {
                el.child(
                    Badge::new(
                        SharedString::from(format!("dialog.conversations.event.error.{row_key}")),
                        "error",
                    )
                    .variant(BadgeVariant::Error)
                    .size(BadgeSize::Sm)
                    .render(p)
                    .into_any_element(),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(p.muted_foreground)
                    .child(conversations::format_time(event.timestamp.as_deref())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(p.muted_foreground)
                    .child(conversations::event_summary(event)),
            )
            .when_some(event.model.clone(), |el, m| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(m),
                )
            });
        if let Some(show_ref) = show_ref.clone() {
            let session_key = session.key.clone();
            row = row.on_click(cx.listener(move |view, _ev, _win, cx| {
                view.conversations_toggle_show(session_key.clone(), show_ref.clone(), cx);
            }));
        }
        let mut wrap = div().flex().flex_col().child(row);
        if open {
            if let Some(key) = detail_key {
                wrap = wrap.child(self.conversations_show_detail(d, &session.key, &key, p));
            }
        }
        wrap.into_any_element()
    }

    /// `ShowDetail` — the `show` resolution under an expanded event
    /// row: resolving note, error, or the match summary + result rows
    /// (`session_key`, matched fields, nested event row / "unparseable
    /// event").
    fn conversations_show_detail(
        &self,
        d: &ConversationsDialog,
        session_key: &str,
        key: &str,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pl(px(16.0))
            .pb(px(4.0));
        let show_ref = key
            .rsplit('\u{0}')
            .next()
            .unwrap_or_default()
            .to_string();
        match d.shows.get(key) {
            None | Some(conversations::ConversationsShowState::Loading) => {
                el = el.child(self.git_note(
                    format!("Resolving {show_ref}…"),
                    p,
                ));
            }
            Some(conversations::ConversationsShowState::Error(err)) => {
                el = el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.destructive)
                        .child(format!("show failed: {err}")),
                );
            }
            Some(conversations::ConversationsShowState::Ready(page)) => {
                let matched = page.matched.unwrap_or(page.results.len() as f64);
                let mut note = format!(
                    "show {} → {} · {} match{} across {} session{}",
                    page.reference.clone().unwrap_or_else(|| show_ref.clone()),
                    page.resolved_kind.clone().unwrap_or_else(|| "?".to_string()),
                    matched as i64,
                    if matched == 1.0 { "" } else { "es" },
                    page.sessions.len(),
                    if page.sessions.len() == 1 { "" } else { "s" },
                );
                if page.truncated {
                    note.push_str(" · truncated at the 200-result cap — narrow the session");
                }
                if let Some(selector) = &page.selector_note {
                    note.push_str(&format!(" · {selector}"));
                }
                el = el.child(self.git_note(note, p));
                if page.results.is_empty() {
                    el = el.child(self.git_note("no matches".to_string(), p));
                } else {
                    let mut list = div().flex().flex_col().gap(px(2.0));
                    for (index, item) in page.results.iter().enumerate() {
                        let mut row = div()
                            .id(SharedString::from(format!(
                                "dialog.conversations.show.{session_key}.{index}"
                            )))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(6.0))
                            .py(px(2.0))
                            .text_size(px(12.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(200.0))
                                    .truncate()
                                    .font_family("Menlo")
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(item.session_key.clone()),
                            );
                        for field in &item.matched_fields {
                            row = row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(10.0))
                                    .text_color(p.muted_foreground)
                                    .child(field.clone()),
                            );
                        }
                        list = list.child(div().flex().flex_col().child(row));
                        match &item.event {
                            Some(event) => {
                                // Nested event row — static (no further
                                // `show` recursion, same as TS which
                                // renders `EventRow` without a toggle).
                                list = list.child(self.conversations_static_event_row(
                                    event,
                                    &format!("{session_key}.{index}"),
                                    p,
                                ));
                            }
                            None => {
                                list = list.child(
                                    div().px(px(6.0)).child(self.git_note(
                                        "unparseable event".to_string(),
                                        p,
                                    )),
                                );
                            }
                        }
                    }
                    el = el.child(list);
                }
            }
        }
        el.into_any_element()
    }

    /// Static `EventRow` — the non-disclosure variant used inside
    /// `show` results (TS renders `EventRow` without `onToggle`).
    fn conversations_static_event_row(
        &self,
        event: &conversations::ConversationsEvent,
        row_key: &str,
        p: &Palette,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(2.0))
            .pl(px(18.0))
            .text_size(px(12.0))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(10.0))
                    .text_color(p.muted_foreground)
                    .child(event.event_type.clone()),
            )
            .when_some(event.turn_index, |el, n| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(format!("t{}", n as i64)),
                )
            })
            .when(event.sidechain, |el| {
                el.child(
                    Badge::new(
                        SharedString::from(format!(
                            "dialog.conversations.event.static.sidechain.{row_key}"
                        )),
                        "sidechain",
                    )
                    .variant(BadgeVariant::Secondary)
                    .size(BadgeSize::Sm)
                    .render(p)
                    .into_any_element(),
                )
            })
            .when(event.is_error == Some(true), |el| {
                el.child(
                    Badge::new(
                        SharedString::from(format!(
                            "dialog.conversations.event.static.error.{row_key}"
                        )),
                        "error",
                    )
                    .variant(BadgeVariant::Error)
                    .size(BadgeSize::Sm)
                    .render(p)
                    .into_any_element(),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(p.muted_foreground)
                    .child(conversations::format_time(event.timestamp.as_deref())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_color(p.muted_foreground)
                    .child(conversations::event_summary(event)),
            )
            .when_some(event.model.clone(), |el, m| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(m),
                )
            })
            .into_any_element()
    }

    /* ------------- usage surface body (#716, TS port) ------------------ */

    /// `StatusBadge` analogue for the usage status/verdict/cache
    /// tri-state strings — the TS `quotaStatus`/`cacheStatus`/
    /// `verdictStatus` mappings reduced to `BadgeVariant`.
    fn usage_badge(
        &self,
        id: String,
        label: String,
        variant_name: &str,
        p: &Palette,
    ) -> gpui::AnyElement {
        let variant = match variant_name {
            "success" => BadgeVariant::Success,
            "warning" => BadgeVariant::Warning,
            "error" => BadgeVariant::Error,
            "info" => BadgeVariant::Info,
            _ => BadgeVariant::Secondary,
        };
        Badge::new(SharedString::from(id), label)
            .variant(variant)
            .size(BadgeSize::Sm)
            .render(p)
            .into_any_element()
    }

    /// `SectionError` — "{label} failed" title + summary/detail note.
    fn usage_error_note(
        &self,
        label: &str,
        error: &usage::UsageErrorInfo,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut detail = error.summary.clone();
        if let Some(d) = &error.detail {
            detail.push_str(" — ");
            detail.push_str(d);
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(format!("{label} failed")),
            )
            .child(self.git_note(detail, p))
            .into_any_element()
    }

    /// `QuotaWindowRow` — label (+differing kind), used-percent share,
    /// the T3 `WindowBar`-style track and the resets metadata line.
    fn usage_window_row(
        &self,
        window: &usage::UsageQuotaWindow,
        p: &Palette,
    ) -> gpui::AnyElement {
        let kind_differs = window
            .kind
            .as_deref()
            .map(|k| {
                window
                    .label
                    .as_deref()
                    .map(|l| !l.eq_ignore_ascii_case(k))
                    .unwrap_or(true)
            })
            .unwrap_or(false);
        let label = window
            .label
            .clone()
            .or_else(|| window.id.clone())
            .unwrap_or_else(|| "window".to_string());
        let used = window.used_percent;
        let used_clamped = used.map(|u| u.clamp(0.0, 100.0));
        let mut title = label.clone();
        if kind_differs {
            if let Some(kind) = &window.kind {
                title.push_str(" · ");
                title.push_str(kind);
            }
        }
        let mut resets = format!(
            "Resets {}",
            usage::format_time(window.resets_at.as_deref())
        );
        if let Some(mins) = window.window_duration_mins {
            resets.push_str(&format!(
                " · {} window",
                usage::format_window_duration(mins)
            ));
        }
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(p.muted_foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(format!(
                                "{} used",
                                usage::format_percent(used)
                            )),
                    ),
            );
        if let Some(clamped) = used_clamped {
            row = row.child(
                div()
                    .h(px(6.0))
                    .w_full()
                    .rounded(px(3.0))
                    .bg(p.muted)
                    .child(
                        div()
                            .h_full()
                            .rounded(px(3.0))
                            .bg(p.foreground)
                            .w(gpui::relative(clamped as f32 / 100.0)),
                    ),
            );
        }
        row.child(self.git_note(resets, p)).into_any_element()
    }

    /// One quota provider/hub/account window list.
    fn usage_window_list(
        &self,
        windows: &[usage::UsageQuotaWindow],
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut list = div().flex().flex_col().gap(px(6.0));
        for w in windows {
            list = list.child(self.usage_window_row(w, p));
        }
        list.into_any_element()
    }

    /// `QuotaProviderCard`/`QuotaHubCard` shared header row: name/id,
    /// status badge, plan, stale/cached badges, reset credits.
    #[allow(clippy::too_many_arguments)]
    fn usage_quota_header(
        &self,
        id_prefix: &str,
        name: &str,
        mono_name: bool,
        status: &str,
        plan: Option<&str>,
        stale: bool,
        stale_reason: Option<&str>,
        cache_hit: Option<bool>,
        cache_age: Option<f64>,
        reset_credits: Option<f64>,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .when(mono_name, |el| el.font_family("Menlo"))
                    .child(name.to_string()),
            )
            .child(self.usage_badge(
                format!("{id_prefix}.status"),
                status.to_string(),
                usage::quota_status_variant(status),
                p,
            ));
        if let Some(plan) = plan {
            row = row.child(self.git_note(plan.to_string(), p));
        }
        if stale {
            let label = match stale_reason {
                Some(r) if !r.is_empty() => format!("stale: {r}"),
                _ => "stale".to_string(),
            };
            row = row.child(self.usage_badge(
                format!("{id_prefix}.stale"),
                label,
                "warning",
                p,
            ));
        }
        if cache_hit == Some(true) {
            let label = match cache_age {
                Some(age) => format!("cached {}s", age.round() as i64),
                None => "cached".to_string(),
            };
            row = row.child(self.usage_badge(
                format!("{id_prefix}.cached"),
                label,
                "info",
                p,
            ));
        }
        if let Some(credits) = reset_credits {
            row = row.child(self.git_note(
                format!(
                    "{} reset credit{}",
                    usage::format_count(credits),
                    if credits == 1.0 { "" } else { "s" }
                ),
                p,
            ));
        }
        row.into_any_element()
    }

    /// `QuotaSection` — error note, skeleton/unavailable line, or the
    /// provider + hub cards and the plugin-side cache ttl note.
    fn usage_quota_section(
        &self,
        machine: &str,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Quota".to_string()),
            );
        let state = self.usage.state(machine);
        if let Some(err) = state.and_then(|s| s.quota_error.as_ref()) {
            el = el.child(self.usage_error_note("Quota", err, p));
        }
        match state.and_then(|s| s.quota.as_ref()) {
            None => {
                let ready = matches!(
                    state.and_then(|s| s.status.as_ref()),
                    Some(usage::UsageMachineStatus::Ready { .. })
                );
                el = el.child(self.git_note(
                    if ready {
                        "Loading quota…".to_string()
                    } else {
                        "Quota unavailable".to_string()
                    },
                    p,
                ));
            }
            Some(report) => {
                if report.providers.is_empty() && report.hubs.is_empty() {
                    el = el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("No quota providers reported".to_string()),
                            )
                            .child(self.git_note(
                                "The usage plugin returned an empty quota report.".to_string(),
                                p,
                            )),
                    );
                }
                for (i, provider) in report.providers.iter().enumerate() {
                    let id = format!("dialog.usage.quota.provider.{i}");
                    let card_sel = id.clone();
                    let mut card = div()
                        .id(SharedString::from(id.clone()))
                        .debug_selector(move || card_sel.clone())
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .border_b_1()
                        .border_color(p.border)
                        .pb(px(8.0))
                        .child(self.usage_quota_header(
                            &id,
                            &provider.provider,
                            false,
                            &provider.status,
                            provider.plan.as_deref(),
                            provider.stale,
                            provider.stale_reason.as_deref(),
                            provider.cache.as_ref().and_then(|c| c.hit),
                            provider.cache.as_ref().and_then(|c| c.age_seconds),
                            provider.reset_credits_available,
                            p,
                        ));
                    if let Some(detail) = &provider.detail {
                        card = card.child(self.git_note(detail.clone(), p));
                    }
                    if provider.status == "ok" {
                        card = card.child(self.usage_window_list(&provider.windows, p));
                        if let Some(checked) = &provider.checked_at {
                            card = card.child(self.git_note(
                                format!("Checked {}", usage::format_time(Some(checked))),
                                p,
                            ));
                        }
                    } else {
                        card = card.child(self.git_note(
                            format!("No quota data — {}", provider.status),
                            p,
                        ));
                    }
                    el = el.child(card);
                }
                if !report.hubs.is_empty() {
                    el = el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .pt(px(4.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Quota hubs".to_string()),
                            )
                            .child(self.git_note(
                                "CLIProxyAPI-compatible hubs reporting nested accounts."
                                    .to_string(),
                                p,
                            )),
                    );
                    for (i, hub) in report.hubs.iter().enumerate() {
                        let id = format!("dialog.usage.quota.hub.{i}");
                        let card_sel = id.clone();
                        let mut card = div()
                            .id(SharedString::from(id.clone()))
                            .debug_selector(move || card_sel.clone())
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .border_b_1()
                            .border_color(p.border)
                            .pb(px(8.0))
                            .child(self.usage_quota_header(
                                &id,
                                &format!("hub:{}", hub.id.clone().unwrap_or_else(|| "unknown".to_string())),
                                true,
                                &hub.status,
                                None,
                                hub.stale,
                                hub.stale_reason.as_deref(),
                                hub.cache.as_ref().and_then(|c| c.hit),
                                hub.cache.as_ref().and_then(|c| c.age_seconds),
                                None,
                                p,
                            ));
                        if let Some(endpoint) = &hub.endpoint {
                            card = card.child(
                                div()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(p.muted_foreground)
                                    .child(endpoint.clone()),
                            );
                        }
                        if let Some(detail) = &hub.detail {
                            card = card.child(self.git_note(detail.clone(), p));
                        }
                        for (ai, account) in hub.accounts.iter().enumerate() {
                            let aid = format!("{id}.account.{ai}");
                            let mut acct = div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .pl(px(10.0))
                                .border_l_1()
                                .border_color(p.border)
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .truncate()
                                                .font_family("Menlo")
                                                .text_size(px(12.0))
                                                .text_color(p.muted_foreground)
                                                .child(
                                                    account
                                                        .account
                                                        .clone()
                                                        .unwrap_or_else(|| "account".to_string()),
                                                ),
                                        )
                                        .child(self.git_note(
                                            account
                                                .provider
                                                .clone()
                                                .unwrap_or_else(|| "?".to_string()),
                                            p,
                                        ))
                                        .child(self.usage_badge(
                                            format!("{aid}.status"),
                                            account.status.clone(),
                                            usage::quota_status_variant(&account.status),
                                            p,
                                        ))
                                        .when_some(account.plan.clone(), |el, plan| {
                                            el.child(self.git_note(plan, p))
                                        }),
                                );
                            if let Some(detail) = &account.detail {
                                acct = acct.child(self.git_note(detail.clone(), p));
                            }
                            acct = acct.child(self.usage_window_list(&account.windows, p));
                            card = card.child(acct);
                        }
                        el = el.child(card);
                    }
                }
                if let Some(ttl) = report.cache_ttl_seconds {
                    el = el.child(self.git_note(
                        format!("Quota cache ttl {ttl}s (plugin-side)"),
                        p,
                    ));
                }
            }
        }
        el.into_any_element()
    }

    /// `ReportNotes` — warnings joined, the plugin hint, and the
    /// export-incomplete warning.
    fn usage_report_notes(&self, report: &usage::UsageReport, p: &Palette) -> gpui::AnyElement {
        let mut el = div().flex().flex_col().gap(px(4.0));
        if !report.warnings.is_empty() {
            el = el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Usage warnings".to_string()),
                    )
                    .child(self.git_note(report.warnings.join(", "), p)),
            );
        }
        if let Some(hint) = &report.hint {
            el = el.child(self.git_note(hint.clone(), p));
        }
        if report
            .source
            .as_ref()
            .map(|s| s.complete == Some(false))
            .unwrap_or(false)
        {
            el = el.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Export incomplete".to_string()),
                    )
                    .child(self.git_note("Totals are partial.".to_string(), p)),
            );
        }
        el.into_any_element()
    }

    /// `TotalsRow` — the eight `dl` stats as label/value pairs.
    fn usage_totals_row(&self, report: &usage::UsageReport, p: &Palette) -> gpui::AnyElement {
        let t = &report.totals;
        let stats: Vec<(&str, String, Option<String>)> = vec![
            ("Events", usage::format_count(t.events), None),
            ("Input tokens", usage::format_count(t.input_tokens), None),
            ("Output tokens", usage::format_count(t.output_tokens), None),
            ("Cache read", usage::format_count(t.cache_read_input_tokens), None),
            ("Cache write", usage::format_count(t.cache_creation_input_tokens), None),
            ("Total tokens", usage::format_count(t.total_tokens), None),
            ("Thinking", usage::format_tokens(t.thinking_tokens), None),
            (
                "Provider cost",
                usage::format_usd(t.provider_reported_cost_usd),
                Some(if t.provider_reported_cost_usd.is_some() {
                    format!(
                        "{} events",
                        usage::format_count(t.provider_reported_cost_events)
                    )
                } else {
                    "not reported".to_string()
                }),
            ),
        ];
        let mut grid = div()
            .flex()
            .flex_wrap()
            .gap(px(12.0))
            .gap_y(px(8.0));
        for (label, value, hint) in stats {
            let mut cell = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(p.muted_foreground)
                        .child(label.to_string()),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(value),
                );
            if let Some(hint) = hint {
                cell = cell.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(p.muted_foreground)
                        .child(hint),
                );
            }
            grid = grid.child(cell);
        }
        grid.into_any_element()
    }

    /// `CacheTokenRow` list — provider + tri-state badge + events +
    /// read/write counts or the plugin detail.
    fn usage_cache_tokens(&self, report: &usage::UsageReport, p: &Palette) -> gpui::AnyElement {
        let mut list = div().flex().flex_col().gap(px(4.0));
        for (i, entry) in report.cache_tokens.iter().enumerate() {
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(self.git_note(entry.provider.clone(), p))
                .child(self.usage_badge(
                    format!("dialog.usage.cache.{i}"),
                    entry.status.clone(),
                    usage::cache_status_variant(&entry.status),
                    p,
                ))
                .child(self.git_note(
                    format!(
                        "{} event{}",
                        usage::format_count(entry.events),
                        if entry.events == 1.0 { "" } else { "s" }
                    ),
                    p,
                ));
            if entry.status == "reported" {
                row = row.child(self.git_note(
                    format!(
                        "Read {} · write {}",
                        usage::format_count(entry.cache_read_input_tokens),
                        usage::format_count(entry.cache_creation_input_tokens)
                    ),
                    p,
                ));
            } else {
                row = row.child(self.git_note(
                    entry
                        .detail
                        .clone()
                        .unwrap_or_else(|| "cache tokens not measured".to_string()),
                    p,
                ));
            }
            list = list.child(row);
        }
        list.into_any_element()
    }

    /// `BreakdownTable` — the T3 raw-table idiom reduced to rows: key,
    /// events, input, output, cache r/w, total.
    fn usage_breakdown_table(
        &self,
        entries: &[usage::UsageBreakdownEntry],
        dimension: usage::UsageBreakdownDimension,
        p: &Palette,
    ) -> gpui::AnyElement {
        if entries.is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(format!(
                            "No measured usage for this {}",
                            dimension.label()
                        )),
                )
                .child(self.git_note(
                    "The plugin reports zeros, not measured zero usage, when the conversations index has no events in this window."
                        .to_string(),
                    p,
                ))
                .into_any_element();
        }
        let mut table = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .pb(px(4.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(dimension.label().to_string()),
                    )
                    .child(div().w(px(70.0)).child("Events".to_string()))
                    .child(div().w(px(70.0)).child("Input".to_string()))
                    .child(div().w(px(70.0)).child("Output".to_string()))
                    .child(div().w(px(90.0)).child("Cache r/w".to_string()))
                    .child(div().w(px(80.0)).child("Total".to_string())),
            );
        for (i, entry) in entries.iter().enumerate() {
            table = table.child(
                div()
                    .id(SharedString::from(format!(
                        "dialog.usage.breakdown.{i}"
                    )))
                    .flex()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .py(px(4.0))
                    .border_b_1()
                    .border_color(p.border.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .font_family("Menlo")
                            .text_color(p.foreground)
                            .child(entry.key.clone().unwrap_or_else(|| "—".to_string())),
                    )
                    .child(
                        div()
                            .w(px(70.0))
                            .child(usage::format_count(entry.events)),
                    )
                    .child(
                        div()
                            .w(px(70.0))
                            .child(usage::format_count(entry.input_tokens)),
                    )
                    .child(
                        div()
                            .w(px(70.0))
                            .child(usage::format_count(entry.output_tokens)),
                    )
                    .child(
                        div()
                            .w(px(90.0))
                            .child(format!(
                                "{}/{}",
                                usage::format_count(entry.cache_read_input_tokens),
                                usage::format_count(entry.cache_creation_input_tokens)
                            )),
                    )
                    .child(
                        div()
                            .w(px(80.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.foreground)
                            .child(usage::format_count(entry.total_tokens)),
                    ),
            );
        }
        table.into_any_element()
    }

    /// `UsageSection` — skeleton note, error note, or the report:
    /// honest zero-events line, notes, totals, cache tokens, breakdown
    /// selector + table, coverage line.
    fn usage_usage_section(
        &self,
        d: &UsageDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child("Usage".to_string()),
            );
        if d.usage.loading() {
            el = el.child(self.git_note("Loading usage…".to_string(), p));
        }
        if let Some(err) = &d.usage.error {
            el = el.child(self.usage_error_note("Usage", err, p));
        }
        if let Some(report) = &d.usage.report {
            let mut inner = div()
                .id("dialog.usage.report")
                .debug_selector(|| "dialog.usage.report".to_string())
                .flex()
                .flex_col()
                .gap(px(8.0));
            if report.totals.events == 0.0 {
                inner = inner.child(self.git_note(
                    "No measured usage in this window — indexed sessions contributed no usage events; the plugin reports zeros, not measured zero usage."
                        .to_string(),
                    p,
                ));
            }
            inner = inner.child(self.usage_report_notes(report, p));
            if report.totals.events > 0.0 {
                inner = inner.child(self.usage_totals_row(report, p));
                if !report.cache_tokens.is_empty() {
                    inner = inner.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Cache tokens".to_string()),
                            )
                            .child(self.git_note(
                                "Provider-reported cache accounting.".to_string(),
                                p,
                            ))
                            .child(self.usage_cache_tokens(report, p)),
                    );
                }
                // Breakdown header + dimension selector.
                let mut head = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.muted_foreground)
                            .child("Breakdown".to_string()),
                    );
                let mut dims = div().flex().items_center().gap(px(2.0));
                for dim in usage::UsageBreakdownDimension::ALL {
                    dims = dims.child(
                        Button::new(
                            SharedString::from(format!(
                                "dialog.usage.dimension.{}",
                                dim.as_str()
                            )),
                            dim.label(),
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .pressed(d.dimension == dim)
                        .selector(SharedString::from(format!(
                            "dialog.usage.dimension.{}",
                            dim.as_str()
                        )))
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            view.usage_set_dimension(dim, cx);
                        }))
                        .render(p, false, false),
                    );
                }
                head = head.child(dims);
                inner = inner
                    .child(head)
                    .child(self.usage_breakdown_table(
                        d.dimension.entries(&report.breakdowns),
                        d.dimension,
                        p,
                    ));
            }
            let c = &report.coverage;
            let mut coverage = format!(
                "Coverage: {} indexed session{}, ({} ok",
                usage::format_count(c.sessions_total),
                if c.sessions_total == 1.0 { "" } else { "s" },
                usage::format_count(c.sessions_ok),
            );
            if c.sessions_with_issues > 0.0 {
                coverage.push_str(&format!(
                    ", {} with issues",
                    usage::format_count(c.sessions_with_issues)
                ));
            }
            if c.sessions_stale > 0.0 {
                coverage.push_str(&format!(
                    ", {} stale",
                    usage::format_count(c.sessions_stale)
                ));
            }
            if c.sessions_events_missing > 0.0 {
                coverage.push_str(&format!(
                    ", {} missing events",
                    usage::format_count(c.sessions_events_missing)
                ));
            }
            coverage.push(')');
            inner = inner.child(self.git_note(coverage, p));
            el = el.child(inner);
        }
        el.into_any_element()
    }

    /// `CostSection` — disclaimer, estimate stats, partial/unpriced/
    /// pricing notes and the by-model table; "No cost estimate" when
    /// the report carries no `cost` block.
    fn usage_cost_section(
        &self,
        d: &UsageDialog,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Estimated cost".to_string()),
                    )
                    .child(self.git_note(
                        "List-price estimate from the plugin's pricing table — never a bill."
                            .to_string(),
                        p,
                    )),
            );
        if d.cost.loading() {
            el = el.child(self.git_note("Loading cost…".to_string(), p));
        }
        if let Some(err) = &d.cost.error {
            el = el.child(self.usage_error_note("Cost", err, p));
        }
        if let Some(report) = &d.cost.report {
            if let Some(cost) = &report.cost {
                let mut inner = div()
                    .id("dialog.usage.cost.report")
                    .debug_selector(|| "dialog.usage.cost.report".to_string())
                    .flex()
                    .flex_col()
                    .gap(px(8.0));
                if let Some(disclaimer) = &cost.disclaimer {
                    inner = inner.child(self.git_note(disclaimer.clone(), p));
                }
                let mut stats = div()
                    .flex()
                    .flex_wrap()
                    .items_baseline()
                    .gap(px(16.0))
                    .gap_y(px(6.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.muted_foreground)
                                    .child("Estimate".to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(usage::format_usd(cost.estimated_cost_usd)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.muted_foreground)
                                    .child("Priced models".to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(usage::format_count(cost.priced_models)),
                            ),
                    );
                if let Some(reported) = cost.provider_reported_cost_usd {
                    stats = stats.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.muted_foreground)
                                    .child("Provider-reported".to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(usage::format_usd(Some(reported))),
                            ),
                    );
                }
                inner = inner.child(stats);
                if !cost.estimate_complete {
                    inner = inner.child(self.usage_badge(
                        "dialog.usage.cost.partial".to_string(),
                        "Partial — unpriced models excluded".to_string(),
                        "warning",
                        p,
                    ));
                }
                if !cost.unpriced_models.is_empty() {
                    inner = inner.child(self.git_note(
                        format!(
                            "Unpriced: {}",
                            cost.unpriced_models
                                .iter()
                                .map(|m| {
                                    m.key.clone().unwrap_or_else(|| "(no model)".to_string())
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                        p,
                    ));
                }
                if let Some(pricing) = &cost.pricing {
                    let mut line = format!("Pricing {}", pricing.status);
                    if let Some(known) = pricing.known_models {
                        line.push_str(&format!(" · {} models", usage::format_count(known)));
                    }
                    if let Some(overrides) = pricing.user_overrides {
                        if overrides > 0.0 {
                            line.push_str(&format!(
                                " · {} user override{}",
                                usage::format_count(overrides),
                                if overrides == 1.0 { "" } else { "s" }
                            ));
                        }
                    }
                    if pricing.status == "stale" {
                        line.push_str(" (stale table)");
                    }
                    inner = inner.child(self.git_note(line, p));
                }
                inner = inner.child(self.usage_report_notes(&report.report, p));
                if !cost.by_model.is_empty() {
                    let mut table = div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .text_size(px(12.0))
                                .text_color(p.muted_foreground)
                                .pb(px(4.0))
                                .border_b_1()
                                .border_color(p.border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child("Model".to_string()),
                                )
                                .child(div().w(px(80.0)).child("Tokens".to_string()))
                                .child(div().w(px(90.0)).child("Est. cost".to_string()))
                                .child(div().w(px(90.0)).child("Reported".to_string())),
                        );
                    for (i, row) in cost.by_model.iter().enumerate() {
                        table = table.child(
                            div()
                                .flex()
                                .text_size(px(12.0))
                                .text_color(p.muted_foreground)
                                .py(px(4.0))
                                .border_b_1()
                                .border_color(p.border.opacity(0.5))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family("Menlo")
                                                .text_color(p.foreground)
                                                .child(
                                                    row.entry
                                                        .key
                                                        .clone()
                                                        .unwrap_or_else(|| "—".to_string()),
                                                ),
                                        )
                                        .when(row.cost_source.as_deref() == Some("unpriced"), |el| {
                                            el.child(
                                                Badge::new(
                                                    SharedString::from(format!(
                                                        "dialog.usage.cost.unpriced.{i}"
                                                    )),
                                                    "unpriced",
                                                )
                                                .variant(BadgeVariant::Secondary)
                                                .size(BadgeSize::Sm)
                                                .render(p)
                                                .into_any_element(),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .w(px(80.0))
                                        .child(usage::format_count(row.entry.total_tokens)),
                                )
                                .child(
                                    div()
                                        .w(px(90.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.foreground)
                                        .child(usage::format_usd(row.estimated_cost_usd)),
                                )
                                .child(
                                    div()
                                        .w(px(90.0))
                                        .child(usage::format_usd(
                                            row.entry.provider_reported_cost_usd,
                                        )),
                                ),
                        );
                    }
                    inner = inner.child(table);
                }
                el = el.child(inner);
            } else {
                el = el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child("No cost estimate in this window".to_string()),
                        ),
                );
            }
        }
        el.into_any_element()
    }

    /// `DivergenceSection` — hint, comparison cards (provider + verdict
    /// badge + quota/measured stats + quota windows) and notes.
    fn usage_divergence_section(
        &self,
        d: &UsageDialog,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Quota vs measured divergence".to_string()),
                    )
                    .child(self.git_note(
                        "Compares subscription quota reports against measured usage from the conversations index."
                            .to_string(),
                        p,
                    )),
            );
        if d.divergence.loading() {
            el = el.child(self.git_note("Loading divergence…".to_string(), p));
        }
        if let Some(err) = &d.divergence.error {
            el = el.child(self.usage_error_note("Divergence", err, p));
        }
        if let Some(report) = &d.divergence.report {
            let mut inner = div().flex().flex_col().gap(px(8.0));
            if let Some(hint) = &report.hint {
                inner = inner.child(self.git_note(hint.clone(), p));
            }
            if report.comparisons.is_empty() {
                inner = inner.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .child("No comparisons reported".to_string()),
                        ),
                );
            }
            for (i, comparison) in report.comparisons.iter().enumerate() {
                let id = format!("dialog.usage.divergence.{i}");
                let card_sel = id.clone();
                let mut card = div()
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || card_sel.clone())
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .border_b_1()
                    .border_color(p.border)
                    .pb(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(comparison.provider.clone()),
                            )
                            .child(self.usage_badge(
                                format!("{id}.verdict"),
                                comparison.verdict.clone(),
                                usage::verdict_status_variant(&comparison.verdict),
                                p,
                            ))
                            .when_some(comparison.window_alignment.clone(), |el, align| {
                                el.child(self.git_note(format!("window: {align}"), p))
                            }),
                    );
                if let Some(detail) = &comparison.detail {
                    card = card.child(self.git_note(detail.clone(), p));
                }
                let quota_text = match &comparison.quota {
                    Some(q) => format!(
                        "{}{}{}",
                        q.status,
                        q.plan.as_ref().map(|pl| format!(" ({pl})")).unwrap_or_default(),
                        if q.stale { " (stale)" } else { "" }
                    ),
                    None => "—".to_string(),
                };
                let measured_text = match &comparison.measured {
                    Some(m) => format!(
                        "{} ({} events)",
                        usage::format_count(m.total_tokens),
                        usage::format_count(m.events)
                    ),
                    None => "—".to_string(),
                };
                card = card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(12.0))
                        .gap_y(px(4.0))
                        .text_size(px(12.0))
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(6.0))
                                .child(self.git_note("Quota".to_string(), p))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(quota_text),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(6.0))
                                .child(self.git_note("Measured tokens".to_string(), p))
                                .child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(measured_text),
                                ),
                        ),
                );
                if let Some(quota) = &comparison.quota {
                    if !quota.windows.is_empty() {
                        card = card.child(self.usage_window_list(&quota.windows, p));
                    }
                }
                inner = inner.child(card);
            }
            for (i, note) in report.notes.iter().enumerate() {
                inner = inner.child(
                    div()
                        .id(SharedString::from(format!("dialog.usage.divergence.note.{i}")))
                        .child(self.git_note(note.clone(), p)),
                );
            }
            el = el.child(inner);
        }
        el.into_any_element()
    }

    /// `UsageSurface` body — header Refresh action, loading /
    /// unavailable notes, the conversations-index warning, then the
    /// quota cards, filter bar, and the three lazy sections. Pure
    /// projection of `UsageSurface.tsx`; all async truth lives in
    /// `UsageStore`/`UsageDialog`.
    fn usage_body(
        &self,
        d: &UsageDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let machine = d.machine.clone();
        let refreshing = self.usage.is_refreshing(&machine);
        let mut body = div()
            .id("dialog.usage.scroll")
            .debug_selector(|| "dialog.usage.scroll".to_string())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .max_h(px(560.0))
            .overflow_y_scroll();

        // Header actions — the TS `Refresh` button.
        body = body.child(
            div()
                .flex()
                .justify_end()
                .child(
                    Button::new(
                        "dialog.usage.refresh",
                        if refreshing { "Refreshing…" } else { "Refresh" },
                    )
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Xs)
                    .disabled(refreshing)
                    .selector("dialog.usage.refresh".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.usage_refresh(cx);
                    }))
                    .render(p, false, false),
                ),
        );

        let state = self.usage.state(&machine);
        let status = state.and_then(|s| s.status.as_ref());
        let has_quota = state.map(|s| s.quota.is_some()).unwrap_or(false);

        if matches!(status, Some(usage::UsageMachineStatus::Loading)) && !has_quota {
            body = body.child(self.git_note("Loading usage…".to_string(), p));
        }
        if let Some(usage::UsageMachineStatus::Unavailable { reason, detail }) = status {
            let mut note = usage::unavailable_label(*reason).to_string();
            if let Some(detail) = detail {
                note.push_str(" — ");
                note.push_str(detail);
            }
            if has_quota {
                note.push_str(" (showing last known quota)");
            }
            body = body.child(self.git_note(note, p));
        }
        if let Some(source) = usage::index_unavailable(&d.capability) {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child("Conversations index unavailable".to_string()),
                    )
                    .child(self.git_note(
                        format!(
                            "{} Usage, cost and divergence will be empty until the index is built (rebuildup.conversations index). Quota is unaffected.",
                            usage::index_unavailable_text(Some(source))
                        ),
                        p,
                    )),
            );
        }

        let ready = matches!(status, Some(usage::UsageMachineStatus::Ready { .. }));
        if ready || has_quota {
            body = body.child(self.usage_quota_section(&machine, p));

            // FilterBar — provider/from/to dialog fields (indices 0-2).
            let mut filters = div()
                .flex()
                .flex_wrap()
                .items_end()
                .gap(px(8.0));
            filters = filters.child(self.dialog_field_row(
                p,
                "dialog.usage.filter.provider",
                "Provider",
                &d.provider,
                0,
                "Provider",
            ));
            filters = filters.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child("From".to_string()),
                    )
                    .child(self.dialog_field_row(
                        p,
                        "dialog.usage.filter.from",
                        "",
                        &d.from,
                        1,
                        "From (inclusive, ISO)",
                    )),
            );
            filters = filters.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child("To".to_string()),
                    )
                    .child(self.dialog_field_row(
                        p,
                        "dialog.usage.filter.to",
                        "",
                        &d.to,
                        2,
                        "To (inclusive, ISO)",
                    )),
            );
            body = body.child(filters);

            body = body.child(self.usage_usage_section(d, p, cx));
            body = body.child(self.usage_cost_section(d, p));
            body = body.child(self.usage_divergence_section(d, p));
        }
        body.into_any_element()
    }

    /* -------------------- handoffs surface body (#716) ------------------ */

    /// `StatusBadge` analogue for the handoff status/check/resume
    /// variant names (`handoff_status_variant` etc.).
    fn handoffs_badge(
        &self,
        id: String,
        label: String,
        variant_name: &str,
        p: &Palette,
    ) -> gpui::AnyElement {
        let variant = match variant_name {
            "success" => BadgeVariant::Success,
            "warning" => BadgeVariant::Warning,
            "error" => BadgeVariant::Error,
            "info" => BadgeVariant::Info,
            _ => BadgeVariant::Secondary,
        };
        Badge::new(SharedString::from(id), label)
            .variant(variant)
            .size(BadgeSize::Sm)
            .render(p)
            .into_any_element()
    }

    /// Section heading — the TS `text-2xs font-medium uppercase
    /// tracking-wide text-muted-foreground` h3/h4 style.
    fn handoffs_heading(&self, text: &str, p: &Palette) -> gpui::AnyElement {
        div()
            .text_size(px(11.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(p.muted_foreground)
            .child(text.to_uppercase())
            .into_any_element()
    }

    /// `TransferCheckBadge` — `ok` renders nothing; anything else is a
    /// `{state}: {reason}` badge.
    fn handoffs_transfer_badge(
        &self,
        check: &handoffs::HandoffCheck,
        p: &Palette,
    ) -> Option<gpui::AnyElement> {
        if check.state == "ok" {
            return None;
        }
        let label = match &check.reason {
            Some(reason) if !reason.is_empty() => format!("{}: {reason}", check.state),
            _ => check.state.clone(),
        };
        Some(
            self.handoffs_badge(
                format!("dialog.handoffs.badge.check.{}", check.state),
                label,
                handoffs::check_status_variant(&check.state),
                p,
            ),
        )
    }

    /// `CheckLine` — shared by `HandoffCheck`/`HandoffTargetCheck`
    /// (both carry `state`+`reason`); the caller decides presence.
    fn handoffs_check_line(
        &self,
        label: &str,
        state: &str,
        reason: Option<&str>,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .w(px(80.0))
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(label.to_string()),
            )
            .child(self.handoffs_badge(
                format!("dialog.handoffs.badge.line.{label}.{state}"),
                state.to_string(),
                handoffs::check_status_variant(state),
                p,
            ));
        if let Some(reason) = reason {
            row = row.child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(reason.to_string()),
            );
        }
        row.into_any_element()
    }

    /// `HandoffRow` — the selectable record row (id + badges +
    /// metadata lines).
    fn handoffs_row(
        &self,
        item: &handoffs::HandoffListItem,
        selected: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = item.id.clone();
        let target = handoffs::item_target_label(item);
        let lineage = item.relationship.as_ref().map(|rel| {
            if handoffs::is_lineage_kind(&rel.kind) {
                rel.kind.clone()
            } else {
                format!("lineage:{}", rel.kind)
            }
        });
        let child_count = item.child_count;
        let refs = item.ref_count;
        let has_excerpt = item.has_excerpt;
        let updated_differs = item
            .updated_at
            .as_ref()
            .zip(item.created_at.as_ref())
            .is_some_and(|(u, c)| u != c);
        let created = handoffs::format_time(item.created_at.as_deref());
        let src_pane = item
            .transfer
            .as_ref()
            .and_then(|t| t.pane_id.clone());
        let updated = handoffs::format_time(item.updated_at.as_deref());

        let mut row = div()
            .id(SharedString::from(format!("dialog.handoffs.row.{id}")))
            .debug_selector({
                let i = id.clone();
                move || format!("dialog.handoffs.row.{i}")
            })
            .flex()
            .flex_col()
            .gap(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(if selected {
                p.primary
            } else {
                p.border
            })
            .px(px(8.0))
            .py(px(6.0))
            .cursor_pointer()
            .hover(|s| s.bg(p.accent))
            .when(selected, |el| el.bg(p.accent));

        let mut top = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .truncate()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .child(item.id.clone()),
            )
            .child(self.handoffs_badge(
                format!("dialog.handoffs.badge.status.{id}"),
                item.status.clone(),
                handoffs::handoff_status_variant(&item.status),
                p,
            ));
        if let Some(strategy) = &item.strategy {
            top = top.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(strategy.clone()),
            );
        }
        if let Some(kind) = lineage {
            top = top.child(
                Badge::new(
                    SharedString::from(format!("dialog.handoffs.badge.lineage.{id}")),
                    kind,
                )
                .variant(BadgeVariant::Outline)
                .size(BadgeSize::Sm)
                .render(p)
                .into_any_element(),
            );
        }
        if child_count > 0.0 {
            top = top.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!(
                        "{} child{}",
                        child_count as i64,
                        if child_count == 1.0 { "" } else { "ren" }
                    )),
            );
        }
        if let Some(badge) = self.handoffs_transfer_badge(&item.transfer_check, p) {
            top = top.child(badge);
        }
        row = row.child(top);

        let mut meta = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.0))
            .gap_y(px(2.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("created {created}")),
            );
        if let Some(pane) = src_pane {
            meta = meta.child(
                div()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("src {pane}")),
            );
        }
        if let Some(target) = target {
            meta = meta.child(
                div()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("→ {target}")),
            );
        }
        meta = meta.child(
            div()
                .text_size(px(11.0))
                .text_color(p.muted_foreground)
                .child(format!(
                    "{} ref{}{}",
                    refs as i64,
                    if refs == 1.0 { "" } else { "s" },
                    if has_excerpt { " + excerpt" } else { "" }
                )),
        );
        if updated_differs {
            meta = meta.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("updated {updated}")),
            );
        }
        row = row.child(meta);

        row.on_click(cx.listener(move |view, _ev, _win, cx| {
            view.handoffs_select(&id, cx);
        }))
        .into_any_element()
    }

    /// `remote {label ?? machine_id ?? "?"} (target) · session s` —
    /// shared by the execution block and the mutation result; the
    /// `disabled` suffix appears only on `execution.remote`.
    fn handoffs_remote_text(remote: &handoffs::HandoffRemoteExecution, disabled: bool) -> String {
        let mut text = format!(
            "remote {}",
            remote
                .label
                .as_deref()
                .or(remote.machine_id.as_deref())
                .unwrap_or("?")
        );
        if let Some(target) = &remote.target {
            text.push_str(&format!(" ({target})"));
        }
        if let Some(session) = &remote.session {
            text.push_str(&format!(" · session {session}"));
        }
        if disabled && !remote.enabled {
            text.push_str(" · disabled");
        }
        text
    }

    /// `PayloadSection` — refs (resolved or raw), excerpt, requirements.
    fn handoffs_payload_section(
        &self,
        record: &handoffs::HandoffRecord,
        report: &handoffs::HandoffStatusReport,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.handoffs_heading("Payload", p));
        let payload = &record.payload;
        if payload.refs.is_empty() && payload.excerpt.is_none() {
            el = el.child(self.git_note("no payload refs or excerpt".to_string(), p));
        }
        if !payload.refs.is_empty() {
            let mut refs = div().flex().flex_col();
            if let Some(resolutions) = &report.payload_resolution {
                for (index, resolution) in resolutions.iter().enumerate() {
                    let mut line = div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .rounded(px(2.0))
                        .px(px(6.0))
                        .py(px(4.0))
                        .child(
                            div()
                                .mt(px(2.0))
                                .flex_shrink_0()
                                .child(self.handoffs_badge(
                                    format!("dialog.handoffs.badge.res.{index}"),
                                    resolution.state.clone(),
                                    handoffs::check_status_variant(&resolution.state),
                                    p,
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .font_family("mono")
                                        .text_size(px(11.0))
                                        .child(handoffs::ref_summary(&resolution.refr)),
                                ),
                        );
                    if let Some(detail) = &resolution.detail {
                        line = line.child(
                            div()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground)
                                .child(detail.clone()),
                        );
                    }
                    refs = refs.child(line);
                }
            } else {
                for refr in &payload.refs {
                    refs = refs.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(px(2.0))
                            .px(px(6.0))
                            .py(px(4.0))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .truncate()
                                    .font_family("mono")
                                    .text_size(px(11.0))
                                    .child(handoffs::ref_summary(refr)),
                            ),
                    );
                }
            }
            el = el.child(refs);
        }
        if report.payload_resolution.is_none() {
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground.opacity(0.7))
                    .child("ref resolution not requested for this read".to_string()),
            );
        }
        if let Some(missing) = report.missing_refs {
            if missing > 0.0 {
                el = el.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.warning)
                        .child(format!(
                            "{} missing ref{} — owner plugin confirmed absence (never an error)",
                            missing as i64,
                            if missing == 1.0 { "" } else { "s" }
                        )),
                );
            }
        }
        if let Some(excerpt) = &payload.excerpt {
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p.border)
                .px(px(8.0))
                .py(px(6.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .child(excerpt.text.clone()),
                );
            let mut meta = format!(
                "excerpt{}",
                if excerpt.truncated { " (truncated)" } else { "" }
            );
            if let Some(source) = &excerpt.source {
                meta.push_str(&format!(" · source: {source}"));
            }
            box_el = box_el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground.opacity(0.7))
                    .child(meta),
            );
            el = el.child(box_el);
        }
        if !payload.requirements.is_empty() {
            let mut reqs = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child("requirements".to_string()),
                );
            for req in &payload.requirements {
                reqs = reqs.child(
                    div().text_size(px(11.0)).child(format!("• {req}")),
                );
            }
            el = el.child(reqs);
        }
        el.into_any_element()
    }

    /// `ExecutionSection` — the recorded execute outcome, or
    /// "never executed".
    fn handoffs_execution_section(
        &self,
        record: &handoffs::HandoffRecord,
        p: &Palette,
    ) -> gpui::AnyElement {
        let mut el = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(self.handoffs_heading("Execution", p));
        let Some(exec) = &record.execution else {
            return el
                .child(self.git_note("never executed".to_string(), p))
                .into_any_element();
        };
        // strategy + provider + decided row.
        let mut strategy = format!(
            "strategy {}",
            exec.strategy_used.as_deref().unwrap_or("—")
        );
        if let Some(record_strategy) = &record.strategy {
            if Some(record_strategy.as_str()) != exec.strategy_used.as_deref() {
                strategy.push_str(&format!(" (record: {record_strategy})"));
            }
        }
        let mut head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(12.0))
            .gap_y(px(2.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(strategy),
            );
        if let Some(kind) = &exec.provider_kind {
            head = head.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("provider {kind}")),
            );
        }
        if let Some(decided) = &exec.decided_at {
            head = head.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("decided {}", handoffs::format_time(Some(decided)))),
            );
        }
        el = el.child(head);
        if let Some(decision) = &exec.decision {
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(decision.clone()),
            );
        }
        if let Some(target) = &exec.target {
            let mut line = format!(
                "target {}",
                target.pane_id.as_deref().unwrap_or("?")
            );
            if let Some(ws) = &target.workspace_id {
                line.push_str(&format!(" ws {ws}"));
            }
            line.push_str(if target.created {
                " (created)"
            } else {
                " (reused)"
            });
            el = el.child(
                div()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(line),
            );
        }
        if let Some(agent) = &exec.agent {
            let mut line = format!(
                "agent {} ({})",
                agent.name.as_deref().unwrap_or("?"),
                agent.kind.as_deref().unwrap_or("?")
            );
            if let Some(status) = &agent.agent_status {
                line.push_str(&format!(" · {status}"));
            }
            if let Some(pane) = &agent.pane_id {
                line.push_str(&format!(" · {pane}"));
            }
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(line),
            );
        }
        if let Some(prompt) = &exec.prompt {
            let mut line = format!(
                "prompt {}",
                match prompt.chars {
                    Some(chars) => format!("{chars} chars"),
                    None => "delivered".to_string(),
                }
            );
            if let Some(at) = &prompt.delivered_at {
                line.push_str(&format!(" at {}", handoffs::format_time(Some(at))));
            }
            if prompt.waited {
                line.push_str(" · waited");
            }
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(line),
            );
        }
        if let Some(error) = &exec.error {
            let mut line = format!(
                "failed at {}: {}",
                error.step.as_deref().unwrap_or("?"),
                error.message.as_deref().unwrap_or("unknown error")
            );
            if let Some(at) = &error.at {
                line.push_str(&format!(" ({})", handoffs::format_time(Some(at))));
            }
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.destructive)
                    .child(line),
            );
        }
        if let Some(observed) = &exec.observed {
            let mut line = format!(
                "observed agent_status {}",
                observed.agent_status.as_deref().unwrap_or("—")
            );
            if let Some(present) = observed.pane_present {
                line.push_str(&format!(
                    " · pane {}",
                    if present { "present" } else { "missing" }
                ));
            }
            if let Some(at) = &observed.checked_at {
                line.push_str(&format!(" · {}", handoffs::format_time(Some(at))));
            }
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(line),
            );
        }
        if let Some(remote) = &exec.remote {
            el = el.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(Self::handoffs_remote_text(remote, true)),
            );
        }
        if let Some(worktree) = &exec.worktree {
            let mut line = format!("worktree {}", worktree.path.as_deref().unwrap_or("?"));
            if let Some(branch) = &worktree.branch {
                line.push_str(&format!(" @ {branch}"));
            }
            el = el.child(
                div()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(line),
            );
        }
        if exec.cleaned_up {
            el = el.child(self.git_note(
                "failure cleanup closed the created pane".to_string(),
                p,
            ));
        }
        el.into_any_element()
    }

    /// `HandoffActions` — the mutation buttons gated on
    /// `handoffsSupportsMutation` + record shape; `None` renders
    /// nothing like the TS `null`.
    fn handoffs_actions(
        &self,
        d: &handoffs::HandoffDialog,
        record: &handoffs::HandoffRecord,
        transfer_check: &handoffs::HandoffCheck,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let cap = d.capability_lookup();
        let can_execute = handoffs::supports_mutation(cap, "execute") == Some(true)
            && matches!(record.status.as_str(), "pending" | "ready");
        let can_delegate = handoffs::supports_mutation(cap, "delegate") == Some(true);
        let can_merge_back = handoffs::supports_mutation(cap, "merge-back") == Some(true)
            && record.relationship.is_some();
        if !can_execute && !can_delegate && !can_merge_back {
            return None;
        }
        let mut row = div().flex().flex_wrap().items_center().gap(px(4.0));
        if can_execute {
            row = row.child(
                Button::new("dialog.handoffs.action.execute", "Execute")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Xs)
                    .selector("dialog.handoffs.action.execute".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.handoffs_open_mutation(
                            handoffs::HandoffMutationAction::Execute,
                            cx,
                        );
                    }))
                    .render(p, false, false),
            );
        }
        if can_delegate {
            row = row.child(
                Button::new("dialog.handoffs.action.delegate", "Delegate")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Xs)
                    .selector("dialog.handoffs.action.delegate".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.handoffs_open_mutation(
                            handoffs::HandoffMutationAction::Delegate,
                            cx,
                        );
                    }))
                    .render(p, false, false),
            );
        }
        if can_merge_back {
            row = row.child(
                Button::new("dialog.handoffs.action.merge-back", "Merge back")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Xs)
                    .selector("dialog.handoffs.action.merge-back".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.handoffs_open_mutation(
                            handoffs::HandoffMutationAction::MergeBack,
                            cx,
                        );
                    }))
                    .render(p, false, false),
            );
        }
        let _ = transfer_check;
        Some(row.into_any_element())
    }

    /// `HandoffDetail` — loading/error states plus the full record
    /// card (identity, actions, source/target/lineage, checks,
    /// payload, execution, fetch footer).
    fn handoffs_detail(
        &self,
        d: &handoffs::HandoffDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let detail = d.detail.as_ref();
        let handoff_id = d.selected_id.clone().unwrap_or_default();
        let loading = detail.map(|x| x.loading).unwrap_or(true);
        let report = detail.and_then(|x| x.report.as_ref());
        let error = detail.and_then(|x| x.error.as_ref());
        if loading && report.is_none() {
            return self
                .git_note(
                    format!(
                        "loading status for {handoff_id}… (resolves payload refs via owner plugins)"
                    ),
                    p,
                );
        }
        if let Some(error) = error {
            return div()
                .text_size(px(11.0))
                .text_color(p.destructive)
                .child(format!("status failed: {error}"))
                .into_any_element();
        }
        let Some(report) = report else {
            return div().into_any_element();
        };
        let record = &report.handoff;

        let mut card = div()
            .id("dialog.handoffs.detail")
            .debug_selector(|| "dialog.handoffs.detail".to_string())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p.border)
            .px(px(8.0))
            .py(px(6.0));

        // Identity row — id + status badge + strategy.
        let mut head = div()
            .flex()
            .min_w(px(0.0))
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .truncate()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .child(record.id.clone()),
            )
            .child(self.handoffs_badge(
                format!("dialog.handoffs.badge.detail.{}", record.id),
                record.status.clone(),
                handoffs::handoff_status_variant(&record.status),
                p,
            ));
        if let Some(strategy) = &record.strategy {
            head = head.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(strategy.clone()),
            );
        }
        card = card.child(head);
        card = card.child(
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.0))
                .gap_y(px(2.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "created {}",
                            handoffs::format_time(record.created_at.as_deref())
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "updated {}",
                            handoffs::format_time(record.updated_at.as_deref())
                        )),
                ),
        );

        if let Some(actions) =
            self.handoffs_actions(d, record, &report.transfer_check, p, cx)
        {
            card = card.child(actions);
        }

        // Source — transfer identity captured at create time.
        if let Some(transfer) = &record.transfer {
            let mut source = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(self.handoffs_heading("Source", p));
            let mut meta = div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.0))
                .gap_y(px(2.0));
            if let Some(pane) = &transfer.pane_id {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("pane {pane}")),
                );
            }
            if let Some(ws) = &transfer.workspace_id {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("ws {ws}")),
                );
            }
            if let Some(host) = &transfer.host {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("host {host}")),
                );
            }
            if let Some(session) = &transfer.herdr_session {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("session {session}")),
                );
            }
            if let Some(kind) = &transfer.provider_kind {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("provider {kind}")),
                );
            }
            if let Some(cwd) = &transfer.cwd {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(cwd.clone()),
                );
            }
            source = source.child(meta);
            if let Some(value) = transfer
                .agent_session
                .as_ref()
                .and_then(|a| a.value.clone())
            {
                let mut line = format!("agent_session {value}");
                if let Some(seq) = transfer.state_change_seq {
                    line.push_str(&format!(" · seq {seq}"));
                }
                source = source.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(line),
                );
            }
            card = card.child(source);
        }

        // Target intent.
        if let Some(target) = &record.target {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(self.handoffs_heading("Target intent", p));
            let mut meta = div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.0))
                .gap_y(px(2.0));
            if let Some(pane) = &target.pane_id {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("pane {pane}")),
                );
            }
            if let Some(ws) = &target.workspace_id {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("ws {ws}")),
                );
            }
            if let Some(hint) = &target.provider_hint {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("hint {hint}")),
                );
            }
            if let Some(note) = &target.note {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(note.clone()),
                );
            }
            section = section.child(meta);
            card = card.child(section);
        }

        // Lineage.
        if let Some(rel) = &record.relationship {
            let mut section = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(self.handoffs_heading("Lineage", p));
            let parent_id = rel.parent_id.clone();
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(format!("{} · parent ", rel.kind)),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!(
                                "dialog.handoffs.parent.{}",
                                record.id
                            )),
                            parent_id.clone(),
                        )
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Xs)
                        .selector(SharedString::from(format!(
                            "dialog.handoffs.parent.{}",
                            record.id
                        )))
                        .on_click(cx.listener(move |view, _ev, _win, cx| {
                            view.handoffs_select_child(&parent_id, cx);
                        }))
                        .render(p, false, false),
                    )
                    .when_some(rel.note.clone(), |el, note| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground)
                                .child(format!(" — {note}")),
                        )
                    }),
            );
            if let Some(lineage) = &report.lineage {
                if !lineage.children.is_empty() {
                    let mut children = div()
                        .id("dialog.handoffs.children")
                        .debug_selector(|| "dialog.handoffs.children".to_string())
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .pl(px(8.0));
                    for child in &lineage.children {
                        let cid = child.id.clone();
                        let mut line = div()
                            .id(SharedString::from(format!(
                                "dialog.handoffs.child.{cid}"
                            )))
                            .debug_selector({
                                let c = cid.clone();
                                move || format!("dialog.handoffs.child.{c}")
                            })
                            .flex()
                            .min_w(px(0.0))
                            .items_center()
                            .gap(px(8.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(p.accent))
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .truncate()
                                    .font_family("mono")
                                    .text_size(px(11.0))
                                    .child(child.id.clone()),
                            );
                        if let Some(kind) = &child.kind {
                            line = line.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground.opacity(0.7))
                                    .child(kind.clone()),
                            );
                        }
                        if let Some(status) = &child.status {
                            line = line.child(self.handoffs_badge(
                                format!("dialog.handoffs.badge.child.{cid}"),
                                status.clone(),
                                handoffs::handoff_status_variant(status),
                                p,
                            ));
                        }
                        children = children.child(
                            line.on_click(cx.listener(move |view, _ev, _win, cx| {
                                view.handoffs_select_child(&cid, cx);
                            })),
                        );
                    }
                    section = section.child(children);
                }
                if lineage.parent_missing {
                    section = section.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.warning)
                            .child("linked parent record is missing".to_string()),
                    );
                }
            }
            card = card.child(section);
        }

        // Checks.
        let mut checks = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(self.handoffs_heading("Checks", p));
        checks = checks.child(self.handoffs_check_line(
            "transfer",
            &report.transfer_check.state,
            report.transfer_check.reason.as_deref(),
            p,
        ));
        if let Some(target_check) = &report.target_check {
            let mut detail = div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(self.handoffs_check_line(
                    "target",
                    &target_check.state,
                    target_check.reason.as_deref(),
                    p,
                ));
            let mut meta = div()
                .flex()
                .flex_wrap()
                .gap_x(px(12.0))
                .gap_y(px(2.0))
                .pl(px(80.0));
            if let Some(present) = target_check.pane_present {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "pane {}",
                            if present { "present" } else { "missing" }
                        )),
                );
            }
            if let Some(status) = &target_check.agent_status {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("agent: {status}")),
                );
            }
            if let Some(seq) = target_check.state_change_seq {
                meta = meta.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("seq {seq}")),
                );
            }
            if let Some(value) = target_check
                .agent_session
                .as_ref()
                .and_then(|a| a.value.clone())
            {
                meta = meta.child(
                    div()
                        .font_family("mono")
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!("session {value}")),
                );
            }
            detail = detail.child(meta);
            checks = checks.child(detail);
        }
        if let Some(remote_check) = &report.remote_check {
            let mut parts: Vec<String> = Vec::new();
            if let Some(label) = remote_check
                .label
                .as_ref()
                .or(remote_check.machine_id.as_ref())
            {
                parts.push(label.clone());
            }
            if let Some(target) = &remote_check.target {
                parts.push(target.clone());
            }
            if let Some(session) = &remote_check.session {
                parts.push(format!("session {session}"));
            }
            if let Some(reason) = &remote_check.reason {
                parts.push(reason.clone());
            }
            if let Some(note) = &remote_check.note {
                parts.push(note.clone());
            }
            checks = checks.child(
                div()
                    .flex()
                    .min_w(px(0.0))
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(80.0))
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground.opacity(0.7))
                            .child("remote".to_string()),
                    )
                    .child(self.handoffs_badge(
                        format!("dialog.handoffs.badge.remote.{}", record.id),
                        remote_check.state.clone(),
                        handoffs::check_status_variant(&remote_check.state),
                        p,
                    ))
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(parts.join(" · ")),
                    ),
            );
        }
        card = card.child(checks);

        card = card.child(self.handoffs_payload_section(record, report, p));
        card = card.child(self.handoffs_execution_section(record, p));

        let mut footer = format!(
            "status fetched {}",
            handoffs::format_time(report.generated_at.as_deref())
        );
        if let Some(state_file) = &report.state_file {
            footer.push_str(&format!(" · {state_file}"));
        }
        footer.push_str(" · read with --no-reconcile (no state writes)");
        card = card.child(
            div()
                .text_size(px(11.0))
                .text_color(p.muted_foreground.opacity(0.7))
                .child(footer),
        );
        card.into_any_element()
    }

    /// `ResumeInfoSection` — collapsible provider resume-capability
    /// table; opens fetch `resume-info` once via `sync_handoffs`.
    fn handoffs_resume_section(
        &self,
        d: &handoffs::HandoffDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let resume = &d.resume;
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(6.0));
        let mut head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(self.handoffs_heading("Provider resume capability", p));
        head = head.child(
            Button::new(
                "dialog.handoffs.resume.toggle",
                if resume.open { "Hide" } else { "Load" },
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Xs)
            .disabled(resume.loading)
            .selector("dialog.handoffs.resume.toggle".to_string())
            .on_click(cx.listener(|view, _ev, _win, cx| {
                view.handoffs_toggle_resume(cx);
            }))
            .render(p, false, false),
        );
        section = section.child(head);
        if resume.open {
            if resume.loading && resume.report.is_none() {
                section = section.child(self.git_note("loading resume info…".to_string(), p));
            } else if let Some(error) = &resume.error {
                section = section.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.destructive)
                        .child(format!("resume-info failed: {error}")),
                );
            } else if let Some(report) = &resume.report {
                if report.providers.is_empty() {
                    section = section.child(self.git_note(
                        "no providers in the resume table".to_string(),
                        p,
                    ));
                } else {
                    let mut providers = div()
                        .id("dialog.handoffs.resume.providers")
                        .debug_selector(|| "dialog.handoffs.resume.providers".to_string())
                        .flex()
                        .flex_col()
                        .gap(px(4.0));
                    for provider in &report.providers {
                        let mut card = div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p.border)
                            .px(px(8.0))
                            .py(px(6.0));
                        let mut head = div()
                            .flex()
                            .min_w(px(0.0))
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(provider.kind.clone()),
                            )
                            .child(self.handoffs_badge(
                                format!("dialog.handoffs.badge.resume.{}", provider.kind),
                                provider.native_resume.clone(),
                                handoffs::resume_status_variant(&provider.native_resume),
                                p,
                            ));
                        if let Some(source) = &provider.session_id_source {
                            head = head.child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(format!("id: {source}")),
                            );
                        }
                        card = card.child(head);
                        let mut meta = div()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(12.0))
                            .gap_y(px(2.0));
                        if let Some(args) = &provider.resume_args_template {
                            meta = meta.child(
                                div()
                                    .font_family("mono")
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(format!("resume {}", args.join(" "))),
                            );
                        }
                        if let Some(flag) = &provider.model_flag {
                            meta = meta.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground)
                                    .child(format!("model flag {flag}")),
                            );
                        }
                        card = card.child(meta);
                        if let Some(notes) = &provider.notes {
                            card = card.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p.muted_foreground.opacity(0.7))
                                    .child(notes.clone()),
                            );
                        }
                        providers = providers.child(card);
                    }
                    section = section.child(providers);
                }
                if !report.notes.is_empty() {
                    let mut notes = div().flex().flex_col().gap(px(2.0));
                    for note in &report.notes {
                        notes = notes.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.muted_foreground.opacity(0.7))
                                .child(note.clone()),
                        );
                    }
                    section = section.child(notes);
                }
                section = section.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(
                            "native_resume=supported means the provider CLI documents session resume; unknown/unsupported fall back to portable_context — resume is never guessed"
                                .to_string(),
                        ),
                );
            }
        }
        section.into_any_element()
    }

    /// `HandoffMutationDialog` — the confirmation form rendered inline
    /// at the foot of the surface body (the TS nested modal reduced
    /// to a bordered panel; submit gating and busy/result states are
    /// identical).
    fn handoffs_mutation_section(
        &self,
        d: &handoffs::HandoffDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let m = d.mutation.as_ref()?;
        let action = m.action;
        let record = d
            .detail
            .as_ref()
            .and_then(|det| det.report.as_ref())
            .map(|r| &r.handoff);
        let transfer_check = d
            .detail
            .as_ref()
            .and_then(|det| det.report.as_ref())
            .map(|r| &r.transfer_check);
        let remote_ok = m.remote_supported(d.capability_execution());
        let remote_target = m.remote.trim().to_string();
        let result = m.result.clone();

        let mut panel = div()
            .id("dialog.handoffs.mutation")
            .debug_selector(|| "dialog.handoffs.mutation".to_string())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p.ring)
            .px(px(12.0))
            .py(px(10.0));

        panel = panel
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(action.title().to_string()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child(action.description().to_string()),
            );

        // Identity block — always names the target before anything
        // is sent.
        let mut identity = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(p.border)
            .px(px(8.0))
            .py(px(6.0));
        if let Some(record) = record {
            for line in handoffs::mutation_identity_lines(record) {
                identity = identity.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(line),
                );
            }
        }
        if m.is_execute() && remote_ok && !remote_target.is_empty() {
            identity = identity.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.warning)
                    .child(format!(
                        "remote target: saved machine \"{remote_target}\" on this host — probed before any mutation; the remote snapshot drives target planning"
                    )),
            );
        }
        if m.shows_execute_flags() && m.target_mode != handoffs::HandoffTargetMode::Auto {
            let target = match m.target_mode {
                handoffs::HandoffTargetMode::Pane => {
                    format!("pane {}", m.pane_id.trim())
                }
                handoffs::HandoffTargetMode::Workspace => {
                    format!("workspace {}", m.workspace_id.trim())
                }
                handoffs::HandoffTargetMode::NewWorkspace => "new workspace".to_string(),
                handoffs::HandoffTargetMode::Worktree => {
                    let branch = m.worktree_branch.trim();
                    if branch.is_empty() {
                        "worktree".to_string()
                    } else {
                        format!("worktree branch {branch}")
                    }
                }
                handoffs::HandoffTargetMode::Auto => unreachable!(),
            };
            identity = identity.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(format!("target: {target}")),
            );
        }
        panel = panel.child(identity);

        // Execute-flags block — target surface select + conditional
        // fields + provider/model/wait. Field indices follow the TS
        // render order (`handoffs_mutation_field_count`).
        let mut fi = 0usize;
        if m.shows_execute_flags() {
            let mut grid = div().flex().flex_col().gap(px(8.0));
            // Target surface select — five option buttons.
            let mut modes = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child("Target surface".to_string()),
                );
            let mut mode_row = div().flex().flex_wrap().gap(px(4.0));
            for mode in handoffs::HandoffTargetMode::ALL {
                let active = m.target_mode == mode;
                mode_row = mode_row.child(
                    Button::new(
                        SharedString::from(format!(
                            "dialog.handoffs.mutation.target.{}",
                            mode.label()
                        )),
                        mode.label(),
                    )
                    .variant(if active {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Xs)
                    .pressed(active)
                    .selector(SharedString::from(format!(
                        "dialog.handoffs.mutation.target.{}",
                        mode.label()
                    )))
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.handoffs_mutation_set_target(mode, cx);
                    }))
                    .render(p, false, false),
                );
            }
            modes = modes.child(mode_row);
            grid = grid.child(modes);
            match m.target_mode {
                handoffs::HandoffTargetMode::Pane => {
                    grid = grid.child(self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.pane",
                        "Pane id",
                        &m.pane_id,
                        fi,
                        "w1:p2",
                    ));
                    fi += 1;
                }
                handoffs::HandoffTargetMode::Workspace => {
                    grid = grid.child(self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.workspace",
                        "Workspace id",
                        &m.workspace_id,
                        fi,
                        "w2",
                    ));
                    fi += 1;
                }
                handoffs::HandoffTargetMode::Worktree => {
                    grid = grid.child(self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.worktree-branch",
                        "Worktree branch (optional)",
                        &m.worktree_branch,
                        fi,
                        "handoff/x",
                    ));
                    fi += 1;
                    grid = grid.child(self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.worktree-base",
                        "Worktree base (optional)",
                        &m.worktree_base,
                        fi,
                        "HEAD",
                    ));
                    fi += 1;
                }
                _ => {}
            }
            let provider_placeholder = record
                .and_then(|r| r.target.as_ref())
                .and_then(|t| t.provider_hint.clone())
                .unwrap_or_else(|| "e.g. claude".to_string());
            grid = grid
                .child(self.dialog_field_row(
                    p,
                    "dialog.handoffs.mutation.provider",
                    "Provider hint (optional)",
                    &m.provider,
                    fi,
                    &provider_placeholder,
                ))
                .child({
                    fi += 1;
                    self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.model",
                        "Model (optional)",
                        &m.model,
                        fi,
                        "provider model flag value",
                    )
                })
                .child({
                    fi += 1;
                    self.dialog_field_row(
                        p,
                        "dialog.handoffs.mutation.wait",
                        "Wait for agent ms (optional)",
                        &m.wait_ms,
                        fi,
                        "e.g. 30000",
                    )
                });
            fi += 1;
            panel = panel.child(grid);
        }
        if m.is_execute() && remote_ok {
            panel = panel.child(self.dialog_field_row(
                p,
                "dialog.handoffs.mutation.remote",
                "Remote machine (optional — saved herdr machine label or id on this host)",
                &m.remote,
                fi,
                "e.g. lab-box",
            ));
            fi += 1;
        }
        if m.is_delegate() {
            let mut strategy = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child("Strategy".to_string()),
                );
            let mut row = div().flex().flex_wrap().gap(px(4.0));
            for (value, label) in [
                ("inherit", "record default"),
                ("native_resume", "native_resume"),
                ("portable_context", "portable_context"),
            ] {
                let active = m.strategy == value;
                row = row.child(
                    Button::new(
                        SharedString::from(format!("dialog.handoffs.mutation.strategy.{value}")),
                        label,
                    )
                    .variant(if active {
                        ButtonVariant::Secondary
                    } else {
                        ButtonVariant::Outline
                    })
                    .size(ButtonSize::Xs)
                    .pressed(active)
                    .selector(SharedString::from(format!(
                        "dialog.handoffs.mutation.strategy.{value}"
                    )))
                    .on_click(cx.listener(move |view, _ev, _win, cx| {
                        view.handoffs_mutation_set_strategy(value, cx);
                    }))
                    .render(p, false, false),
                );
            }
            strategy = strategy.child(row);
            panel = panel.child(strategy);
        }
        if m.is_delegate() || action == handoffs::HandoffMutationAction::MergeBack {
            let (label, placeholder) = if m.is_delegate() {
                (
                    "Task / note for the child (optional)",
                    "bounded task description — becomes the payload excerpt",
                )
            } else {
                (
                    "Result summary for the parent (optional)",
                    "what the child accomplished — delivered to the delegating agent",
                )
            };
            panel = panel.child(self.dialog_field_row(
                p,
                "dialog.handoffs.mutation.task",
                label,
                &m.task,
                fi,
                placeholder,
            ));
            fi += 1;
            panel = panel.child(self.dialog_field_row(
                p,
                "dialog.handoffs.mutation.link-note",
                "Link note (optional)",
                &m.link_note,
                fi,
                "annotates the lineage link",
            ));
            fi += 1;
        }
        if action == handoffs::HandoffMutationAction::MergeBack {
            panel = panel.child(self.dialog_field_row(
                p,
                "dialog.handoffs.mutation.wait",
                "Wait for agent ms (optional)",
                &m.wait_ms,
                fi,
                "e.g. 30000",
            ));
        }

        // Toggles — cleanup (execute flags) / record-only (!execute).
        let mut toggles = div().flex().flex_col().gap(px(8.0));
        if m.shows_execute_flags() {
            toggles = toggles.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(
                            "dialog.handoffs.mutation.cleanup",
                            if m.cleanup_on_failure { "on" } else { "off" },
                        )
                        .variant(if m.cleanup_on_failure {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .pressed(m.cleanup_on_failure)
                        .selector("dialog.handoffs.mutation.cleanup".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.handoffs_mutation_toggle(true, cx);
                        }))
                        .render(p, false, false),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(
                                "Clean up the created surface on failure — only panes the plugin created are closed; reused panes are never closed"
                                    .to_string(),
                            ),
                    ),
            );
        }
        if !m.is_execute() {
            toggles = toggles.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new(
                            "dialog.handoffs.mutation.no-execute",
                            if m.no_execute { "on" } else { "off" },
                        )
                        .variant(if m.no_execute {
                            ButtonVariant::Secondary
                        } else {
                            ButtonVariant::Outline
                        })
                        .size(ButtonSize::Xs)
                        .pressed(m.no_execute)
                        .selector("dialog.handoffs.mutation.no-execute".to_string())
                        .on_click(cx.listener(|view, _ev, _win, cx| {
                            view.handoffs_mutation_toggle(false, cx);
                        }))
                        .render(p, false, false),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(
                                "Record intent only — skip the execute/delivery pipeline"
                                    .to_string(),
                            ),
                    ),
            );
        }
        panel = panel.child(toggles);

        // Warnings — source check + wait validity + submit error.
        if m.shows_execute_flags() {
            if let Some(check) = transfer_check {
                if check.state != "ok" {
                    let mut text = format!("source check: {}", check.state);
                    if let Some(reason) = &check.reason {
                        text.push_str(&format!(" ({reason})"));
                    }
                    text.push_str(
                        " — the plugin will refuse until the source pane/agent generation matches",
                    );
                    panel = panel.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.warning)
                            .child(text),
                    );
                }
            }
        }
        if !m.wait_ms_valid() {
            panel = panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.destructive)
                    .child("wait ms must be a non-negative integer".to_string()),
            );
        }
        if let Some(error) = &m.error {
            panel = panel.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.destructive)
                    .child(format!("mutation failed: {error}")),
            );
        }

        // Result block — the post-mutation record summary.
        if let Some(result) = &result {
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p.border)
                .px(px(8.0))
                .py(px(6.0));
            let head = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(self.handoffs_badge(
                    format!("dialog.handoffs.badge.result.{}", result.record.id),
                    result.record.status.clone(),
                    handoffs::handoff_status_variant(&result.record.status),
                    p,
                ))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(format!(
                            "{} → {}{}",
                            result.command,
                            result.outcome.as_deref().unwrap_or("completed"),
                            if result.dry_run { " (dry run)" } else { "" }
                        )),
                );
            block = block.child(head);
            let mut ids = format!("record {}", result.record.id);
            if let Some(parent) = &result.parent_id {
                ids.push_str(&format!(" · parent {parent}"));
            }
            if let Some(child) = &result.child_id {
                ids.push_str(&format!(" · child {child}"));
            }
            block = block.child(
                div()
                    .font_family("mono")
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(ids),
            );
            if let Some(exec) = &result.record.execution {
                let mut lines = div().flex().flex_col().gap(px(2.0));
                if let Some(strategy) = &exec.strategy_used {
                    lines = lines.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(format!("strategy {strategy}")),
                    );
                }
                if let Some(target) = &exec.target {
                    let mut line = format!(
                        "target {}",
                        target.pane_id.as_deref().unwrap_or("?")
                    );
                    if let Some(ws) = &target.workspace_id {
                        line.push_str(&format!(" ws {ws}"));
                    }
                    line.push_str(if target.created {
                        " (created)"
                    } else {
                        " (reused)"
                    });
                    lines = lines.child(
                        div()
                            .font_family("mono")
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(line),
                    );
                }
                if let Some(agent) = &exec.agent {
                    let mut line = format!(
                        "agent {} ({})",
                        agent.name.as_deref().unwrap_or("?"),
                        agent.kind.as_deref().unwrap_or("?")
                    );
                    if let Some(status) = &agent.agent_status {
                        line.push_str(&format!(" · {status}"));
                    }
                    lines = lines.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(line),
                    );
                }
                if let Some(prompt) = &exec.prompt {
                    lines = lines.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(format!(
                                "prompt {}",
                                match prompt.chars {
                                    Some(chars) => format!("{chars} chars"),
                                    None => "delivered".to_string(),
                                }
                            )),
                    );
                }
                if let Some(error) = &exec.error {
                    lines = lines.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.destructive)
                            .child(format!(
                                "failed at {}: {}",
                                error.step.as_deref().unwrap_or("?"),
                                error.message.as_deref().unwrap_or("unknown")
                            )),
                    );
                }
                if let Some(worktree) = &exec.worktree {
                    let mut line = format!(
                        "worktree {}",
                        worktree.path.as_deref().unwrap_or("?")
                    );
                    if let Some(branch) = &worktree.branch {
                        line.push_str(&format!(" @ {branch}"));
                    }
                    lines = lines.child(
                        div()
                            .font_family("mono")
                            .text_size(px(11.0))
                            .text_color(p.muted_foreground)
                            .child(line),
                    );
                }
                block = block.child(lines);
            }
            if let Some(remote) = &result.remote {
                block = block.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground)
                        .child(Self::handoffs_remote_text(remote, false)),
                );
            }
            panel = panel.child(block);
        }

        // Footer — Cancel/Done + the gated confirm button.
        let mut footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.0));
        footer = footer.child(
            Button::new(
                "dialog.handoffs.mutation.close",
                if result.is_some() { "Done" } else { "Cancel" },
            )
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .disabled(m.busy)
            .selector("dialog.handoffs.mutation.close".to_string())
            .on_click(cx.listener(|view, _ev, _win, cx| {
                view.handoffs_close_mutation(cx);
            }))
            .render(p, false, false),
        );
        if result.is_none() {
            footer = footer.child(
                Button::new("dialog.handoffs.mutation.submit", action.confirm_label())
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .disabled(m.busy || !m.form_valid())
                    .selector("dialog.handoffs.mutation.submit".to_string())
                    .on_click(cx.listener(|view, _ev, _win, cx| {
                        view.handoffs_mutation_submit(cx);
                    }))
                    .render(p, false, false),
            );
        }
        panel = panel.child(footer);
        Some(panel.into_any_element())
    }

    /// `HandoffsSurface` body — intro + refresh, status notes,
    /// contract line, records list with the lazy status filter, the
    /// open record detail and the resume-info section.
    fn handoffs_body(
        &self,
        d: &handoffs::HandoffDialog,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let machine = d.machine.clone();
        let refreshing = self.handoffs.is_refreshing(&machine);
        let mut body = div()
            .id("dialog.handoffs.scroll")
            .debug_selector(|| "dialog.handoffs.scroll".to_string())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .max_h(px(560.0))
            .overflow_y_scroll();

        // Header — intro copy + Refresh (the TS header row).
        let head = div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .min_w(px(0.0))
                    .flex_1()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground)
                    .child(
                        "Handoff and delegation records from the rebuildup.handoff plugin — payload references bound to a source pane/agent generation with a status lifecycle, execution targets, and lineage. execute/delegate/merge-back are offered per host capability behind a confirmation dialog; create stays agent-side (CLI/MCP)."
                            .to_string(),
                    ),
            )
            .child(
                Button::new(
                    "dialog.handoffs.refresh",
                    if refreshing { "Refreshing…" } else { "Refresh" },
                )
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Xs)
                .disabled(refreshing)
                .selector("dialog.handoffs.refresh".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.handoffs_refresh(cx);
                }))
                .render(p, false, false),
            );
        body = body.child(head);

        let state = self.handoffs.state(&machine);
        let status = state.and_then(|s| s.status.as_ref());
        let store_list = state.and_then(|s| s.list.as_ref());
        let store_list_error = state.and_then(|s| s.list_error.as_deref());

        if matches!(status, Some(handoffs::HandoffMachineStatus::Loading))
            && store_list.is_none()
        {
            body = body.child(
                div()
                    .py(px(16.0))
                    .text_center()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child("loading handoffs…".to_string()),
            );
        }
        if let Some(handoffs::HandoffMachineStatus::Unavailable { reason, detail }) = status {
            let mut note = handoffs::unavailable_label(*reason).to_string();
            if let Some(detail) = detail {
                note.push_str(" — ");
                note.push_str(detail);
            }
            if store_list.is_some() {
                note.push_str(" (showing last known records)");
            }
            body = body.child(
                div()
                    .py(px(16.0))
                    .text_center()
                    .text_size(px(12.0))
                    .text_color(p.muted_foreground)
                    .child(note),
            );
        }

        // Contract line — only once the capability probe resolved.
        if let handoffs::HandoffCapabilityProbe::Ready(cap) = &d.capability {
            let mut line = format!("contract {} v{}", cap.contract, cap.version);
            if let Some(execution) = &cap.execution {
                line.push_str(&format!(" · execution: {execution}"));
            }
            body = body.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.muted_foreground.opacity(0.7))
                    .child(line),
            );
        }

        let ready = matches!(
            status,
            Some(handoffs::HandoffMachineStatus::Ready { .. })
        );
        if !(ready || store_list.is_some()) {
            if let Some(mutation) = self.handoffs_mutation_section(d, p, cx) {
                body = body.child(mutation);
            }
            return body.into_any_element();
        }

        // Records section.
        let filtered = d.filtered.as_ref();
        let list = filtered
            .and_then(|f| f.report.as_ref())
            .or(store_list);
        let list_loading = filtered.map(|f| f.loading).unwrap_or(false);
        let list_error = filtered
            .and_then(|f| f.error.as_deref())
            .or(store_list_error);
        let filtering = d.status_filter != "all";

        let mut records = div()
            .flex()
            .flex_col()
            .gap(px(6.0));
        let mut records_head = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(self.handoffs_heading("Records", p));
        // Status filter — option buttons like the TS Select.
        let mut filter_row = div()
            .id("dialog.handoffs.filter")
            .debug_selector(|| "dialog.handoffs.filter".to_string())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0));
        let all_active = d.status_filter == "all";
        filter_row = filter_row.child(
            Button::new("dialog.handoffs.filter.all", "all statuses")
                .variant(if all_active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Xs)
                .pressed(all_active)
                .selector("dialog.handoffs.filter.all".to_string())
                .on_click(cx.listener(|view, _ev, _win, cx| {
                    view.handoffs_set_status_filter("all", cx);
                }))
                .render(p, false, false),
        );
        for status_word in handoffs::HANDOFF_STATUSES {
            let active = d.status_filter == status_word;
            filter_row = filter_row.child(
                Button::new(
                    SharedString::from(format!("dialog.handoffs.filter.{status_word}")),
                    status_word,
                )
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Outline
                })
                .size(ButtonSize::Xs)
                .pressed(active)
                .selector(SharedString::from(format!(
                    "dialog.handoffs.filter.{status_word}"
                )))
                .on_click(cx.listener(move |view, _ev, _win, cx| {
                    view.handoffs_set_status_filter(status_word, cx);
                }))
                .render(p, false, false),
            );
        }
        records_head = records_head.child(filter_row);
        records = records.child(records_head);

        if let Some(error) = list_error {
            records = records.child(
                div()
                    .text_size(px(11.0))
                    .text_color(p.destructive)
                    .child(format!("list failed: {error}")),
            );
        }
        if list_loading {
            records = records.child(self.git_note("loading records…".to_string(), p));
        }
        if let Some(list) = list {
            if !list_loading {
                if list.truncated {
                    records = records.child(self.git_note(
                        format!(
                            "registry truncated — showing {} of {} records",
                            list.count as i64, list.total as i64
                        ),
                        p,
                    ));
                }
                if list.items.is_empty() {
                    records = records.child(self.git_note(
                        if filtering {
                            format!("no {} handoff records", d.status_filter)
                        } else {
                            "no handoff records — agents create them via the rebuildup.handoff CLI or MCP tools".to_string()
                        },
                        p,
                    ));
                } else {
                    let mut rows = div()
                        .id("dialog.handoffs.rows")
                        .debug_selector(|| "dialog.handoffs.rows".to_string())
                        .flex()
                        .flex_col()
                        .gap(px(4.0));
                    for item in &list.items {
                        rows = rows.child(self.handoffs_row(
                            item,
                            d.selected_id.as_deref() == Some(item.id.as_str()),
                            p,
                            cx,
                        ));
                    }
                    records = records.child(rows);
                }
                let mut total = format!(
                    "{} record{} total",
                    list.total as i64,
                    if list.total == 1.0 { "" } else { "s" }
                );
                if let Some(generated) = &list.generated_at {
                    total.push_str(&format!(
                        " · listed {}",
                        handoffs::format_time(Some(generated))
                    ));
                }
                records = records.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p.muted_foreground.opacity(0.7))
                        .child(total),
                );
            }
        }
        body = body.child(records);

        // Record detail.
        if d.selected_id.is_some() && ready {
            let mut detail_section = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(self.handoffs_heading("Record detail", p));
            detail_section = detail_section.child(self.handoffs_detail(d, p, cx));
            body = body.child(detail_section);
        }

        if ready {
            body = body.child(self.handoffs_resume_section(d, p, cx));
        }

        if let Some(mutation) = self.handoffs_mutation_section(d, p, cx) {
            body = body.child(mutation);
        }
        body.into_any_element()
    }

    /* ------------------- dialog action helpers (#667) ------------------ */

    /// Select a file in the git dialog — sets the selection + scope
    /// and issues the diff fetch (the TS `setSelected` + effect).
    fn git_select_file(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        d.selected_path = Some(path.clone());
        d.diff = GitDiffState::Loading;
        let machine = d.machine.clone();
        let pane_id = d.pane_id.clone();
        let staged = d.diff_staged;
        self.issue_git_diff(&machine, &pane_id, staged, Some(path));
        cx.notify();
    }

    /// Staged/unstaged scope toggle — refetches the current selection.
    fn git_toggle_diff_scope(&mut self, staged: bool, cx: &mut Context<Self>) {
        let Some(DialogState::Git(d)) = &mut self.dialog else {
            return;
        };
        if d.diff_staged == staged {
            return;
        }
        d.diff_staged = staged;
        d.diff = GitDiffState::Loading;
        let machine = d.machine.clone();
        let pane_id = d.pane_id.clone();
        let path = d.selected_path.clone();
        self.issue_git_diff(&machine, &pane_id, staged, path);
        cx.notify();
    }

    /// Manual refresh — the TS `refreshKey` bump: status + files
    /// always, plus the active section's reload effect (history page
    /// 1, compare re-run while `ran`, the `pr` status+list pair).
    /// Sync ignores `refreshKey` in TS (`RemoteSyncBlock` reloads only
    /// via its own button/`afterRemoteOp`).
    fn git_refresh(&mut self, cx: &mut Context<Self>) {
        enum SectionReload {
            None,
            Log { limit: u32 },
            Compare,
            Pr,
        }
        let mut reload = SectionReload::None;
        let targets = match &mut self.dialog {
            Some(DialogState::Git(d)) => {
                d.refresh_key += 1;
                d.status = GitStatusState::Loading;
                if matches!(d.files, GitFilesState::Ready(_)) {
                    d.files = GitFilesState::Loading;
                }
                reload = match d.section {
                    GitSection::History
                        if d.supports("log") == Some(true) && d.history.loaded =>
                    {
                        d.history.loading = true;
                        d.history.error = None;
                        SectionReload::Log {
                            limit: d.history.limit,
                        }
                    }
                    GitSection::Compare
                        if d.supports("compare") == Some(true) && d.compare.ran =>
                    {
                        SectionReload::Compare
                    }
                    GitSection::Prs if d.supports("pr") == Some(true) => {
                        d.pr.status = GitPrStatusState::Loading;
                        d.pr.list = GitPrListState::Loading;
                        SectionReload::Pr
                    }
                    _ => SectionReload::None,
                };
                Some((
                    d.machine.clone(),
                    d.pane_id.clone(),
                    d.supports("files") == Some(true),
                    d.pr.repo.clone(),
                    d.pr.list_filter,
                    d.pr.head_filter.clone(),
                ))
            }
            _ => None,
        };
        if let Some((machine, pane_id, files, pr_repo, pr_filter, pr_head)) = targets {
            self.issue_git_status(&machine, &pane_id);
            if files {
                self.issue_git_files(&machine, &pane_id);
            }
            match reload {
                SectionReload::None => {}
                SectionReload::Log { limit } => {
                    self.issue_git_log(&machine, &pane_id, limit, 0)
                }
                SectionReload::Compare => self.git_compare_run(cx),
                SectionReload::Pr => {
                    self.issue_git_pr_status(&machine, &pane_id, &pr_repo);
                    self.issue_git_pr_list(&machine, &pane_id, pr_filter, &pr_head, &pr_repo);
                }
            }
        }
        cx.notify();
    }

    /// `openEntry` — `worktree.open` with the entry params; the busy
    /// key clears when the result lands.
    fn worktrees_open_entry(&mut self, params: serde_json::Value, busy: String, cx: &mut Context<Self>) {
        let Some(DialogState::Worktrees(d)) = &self.dialog else {
            return;
        };
        let machine = d.machine.clone();
        let _ = cx;
        self.worktrees_action(busy, machine, "worktree.open", params, DialogRequest::WorktreesOpen);
    }

    /// `createWorktree` — optional branch/base/label + focus.
    fn worktrees_create(&mut self, cx: &mut Context<Self>) {
        let Some(DialogState::Worktrees(d)) = &self.dialog else {
            return;
        };
        let Some(params) = d.create_params() else {
            return;
        };
        let machine = d.machine.clone();
        let _ = cx;
        self.worktrees_action(
            "create".to_string(),
            machine,
            "worktree.create",
            params,
            DialogRequest::WorktreesCreate,
        );
    }

    /// Confirmed `removeEntry` — `worktree.remove` on the entry's
    /// `open_workspace_id` with the force toggle.
    fn worktrees_confirm_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(DialogState::Worktrees(d)) = &self.dialog else {
            return;
        };
        let Some(confirm) = d.confirm_remove.clone() else {
            return;
        };
        let Some(params) = d.remove_params(&confirm) else {
            return;
        };
        let machine = d.machine.clone();
        let _ = window;
        let _ = cx;
        self.worktrees_action(
            format!("remove:{}", confirm.entry.path.clone().unwrap_or_default()),
            machine,
            "worktree.remove",
            params,
            DialogRequest::WorktreesRemove,
        );
    }
}

/// `CapabilityGate` text for one git section command — `None` when
/// the probe resolved and the command is advertised; otherwise the
/// honest reason (probe failed / still probing / not advertised).
fn git_capability_note(d: &dialogs::GitDialog, supported: Option<bool>) -> Option<String> {
    if supported == Some(true) {
        return None;
    }
    Some(match &d.cap {
        GitCapState::Failed => "git plugin unavailable".to_string(),
        GitCapState::Probing => "checking plugin capabilities…".to_string(),
        GitCapState::Ready(_) => "not supported by this plugin version".to_string(),
    })
}

/// `MutationFeedback` — one-line classified error (destructive) or
/// success notice per `useGitMutation` slot.
fn git_feedback_lines(
    feedback: &dialogs::GitMutationFeedback,
    p: &Palette,
) -> gpui::AnyElement {
    let mut el = div().flex().flex_col().gap(px(2.0));
    if let Some(error) = &feedback.error {
        el = el.child(
            div()
                .text_size(px(11.0))
                .text_color(p.destructive)
                .child(error.clone()),
        );
    }
    if let Some(notice) = &feedback.notice {
        el = el.child(
            div()
                .text_size(px(11.0))
                .text_color(p.success)
                .child(notice.clone()),
        );
    }
    el.into_any_element()
}

/// `SurfaceDetailsSection` title row — medium muted label, optional
/// trailing actions slot already composed by the caller.
fn git_block_title(text: &str, p: &Palette) -> gpui::AnyElement {
    div()
        .text_size(px(11.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(p.muted_foreground)
        .child(text.to_string())
        .into_any_element()
}

/// Standard dialog footer — Cancel (always `cancel_dialog`) plus a
/// primary action routed through `on_submit`. Shared by every
/// `DialogState` variant that ends in a submit/close pair.
fn dialog_footer<F>(
    p: &Palette,
    cx: &mut Context<AppView>,
    id: &str,
    label: &'static str,
    on_submit: F,
) -> gpui::AnyElement
where
    F: Fn(&mut AppView, &mut Window, &mut Context<AppView>) + Send + Sync + 'static,
{
    div()
        .flex()
        .gap(px(8.0))
        .child(
            Button::new(SharedString::from(format!("{id}.cancel")), "Cancel")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!("{id}.cancel")))
                .on_click(cx.listener(|view, _ev, window, cx| {
                    view.cancel_dialog(window, cx);
                }))
                .render(p, false, false),
        )
        .child(
            Button::new(SharedString::from(format!("{id}.submit")), label)
                .variant(ButtonVariant::Default)
                .size(ButtonSize::Sm)
                .selector(SharedString::from(format!("{id}.submit")))
                .on_click(cx.listener(move |view, _ev, window, cx| {
                    on_submit(view, window, cx);
                }))
                .render(p, false, false),
        )
        .into_any_element()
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

//! Product application shell root (issue #1003/#1004/#1005, parent
//! #940).
//!
//! `ProductApp` is the `cpui::App` the `hoxay-cpui` binary drives: one
//! native window hosting the hoxay shell. This slice owns the
//! entry/window lifecycle, theme application, the startup marks, the
//! shell router (`router.rs`, #1004) and the herdr-bridge connection
//! (`bridge_host.rs`, #1005 — the port of the GPUI `BridgeHost`); real
//! shell composition lands in #1006.
//!
//! The shell is honest about what exists: it renders the app-shell
//! frame (topbar + sidebar + main) with *real* bridge state — the
//! machine registry, per-machine errors and, once a session snapshot
//! arrives, workspace/tab/pane counts — and honest empty states before
//! the first frame. Never fixture data (#940 condition).
//!
//! Reconnect/draft invariant (AGENTS.md §3): nothing the user typed is
//! sent automatically after a disconnect. This slice has no terminal
//! input path — input lives view-side and lands with the #1006
//! terminal surfaces; the boundary is documented in
//! `bridge_host.rs`'s module docs.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpui::{App, Ui, Waker, Window};
use serde_json::json;

use crate::bridge_host::{BridgeHost, RpcResultFrame, TerminalInbound, LOCAL_MACHINE};
use crate::forensics::{self, Forensics};
use crate::router::{Router, ShellRoute};

/// UI poll cadence — the GPUI host's 50 ms `poll_bridge` tick
/// (issue #688 cadence; `AppView::poll_bridge` runs on the same
/// interval via its GPUI timer).
const UI_TICK: Duration = Duration::from_millis(50);

/// Forensics heartbeat cadence — `forensics::HEARTBEAT_MS` (the TS
/// `HEARTBEAT_MS` = 250 ms). The tick thread wakes the UI every
/// [`UI_TICK`]; `heartbeat()` itself runs on this cadence so the
/// measured gap is real UI-thread lag, not the poll interval.
const FORENSICS_HEARTBEAT: Duration = Duration::from_millis(forensics::HEARTBEAT_MS);

/// Bound on the `rpc_result` tail kept for #1006 view-side consumers
/// (worktree branch index, plugin panel) — action-paced traffic, so a
/// small ring is ample; oldest sheds first.
const RPC_RESULTS_MAX: usize = 256;

/// The product root view. Owns shell state: `router` (#1004, live),
/// `bridge` (#1005, live), composed surfaces (#1006).
pub struct ProductApp {
    router: Router,
    bridge: BridgeHost,
    /// Stall-forensics probe (issue #715 port) — shared with the
    /// bridge so correlated sends/results and inbound frame types land
    /// in the same ledger the heartbeat/dump reads. Dumps append to
    /// `<config>/logs/diag.jsonl` (the `hoxay-cpui.log` sibling).
    forensics: Arc<Mutex<Forensics>>,
    /// Bounded tail of drained `rpc_result` frames awaiting #1006
    /// consumers — kept so diagnostics/tests can inspect what arrived.
    rpc_results: VecDeque<RpcResultFrame>,
    /// Machine last declared to the hub via `machine_select` — the
    /// `declared_machine` half of the view's selection bookkeeping
    /// (issue #705 parity); `None` until the first poll declares it.
    declared_machine: Option<String>,
    first_frame: bool,
    /// Stop flag for the UI-tick waker thread; `Some` once the first
    /// `ui()` pass captured the waker.
    ticker: Option<Arc<AtomicBool>>,
    /// Last forensics heartbeat instant — heartbeat runs on
    /// [`FORENSICS_HEARTBEAT`] cadence, not per UI pass.
    last_heartbeat: Instant,
}

impl ProductApp {
    pub fn new() -> Self {
        // Forensics dump log mirrors the GPUI host: `<config>/logs/
        // diag.jsonl` under the shared `herdr-t3` profile dir
        // (`startup::config_dir` — `HERDR_T3_CONFIG_DIR` wins). `None`
        // keeps the probe hermetic (dumps still count, no file).
        let forensics = Arc::new(Mutex::new(Forensics::new(
            crate::startup::config_dir()
                .map(|d| d.join("logs").join(forensics::DIAG_LOG_FILE)),
        )));
        // `BridgeHost::start` marks `bridge.hostStart`, builds the
        // production `ConnectFactory` (local → `ensure_local_server` +
        // socket connectors; others → ssh) and defers `SessionHub::
        // start` to a worker so registry IO never blocks first frame.
        let mut bridge = BridgeHost::start();
        bridge.set_forensics(forensics.clone());
        ProductApp {
            router: Router::new_default(),
            bridge,
            forensics,
            rpc_results: VecDeque::new(),
            declared_machine: None,
            first_frame: false,
            ticker: None,
            last_heartbeat: Instant::now(),
        }
    }

    /// The shell router — actions call `navigate`; the view reads
    /// `route()`/`current_hash()` each frame.
    pub fn router(&self) -> &Router {
        &self.router
    }

    /// Mutable router access for navigation actions.
    pub fn router_mut(&mut self) -> &mut Router {
        &mut self.router
    }

    /// Current shell route.
    pub fn route(&self) -> &ShellRoute {
        self.router.route()
    }

    /// The bridge host — read-only accessor for tests/diagnostics.
    pub fn bridge(&self) -> &BridgeHost {
        &self.bridge
    }

    /// The shared stall-forensics probe (issue #715 port).
    pub fn forensics(&self) -> &Arc<Mutex<Forensics>> {
        &self.forensics
    }

    /// Drained `rpc_result` tail awaiting #1006 consumers.
    pub fn rpc_results(&self) -> &VecDeque<RpcResultFrame> {
        &self.rpc_results
    }

    /// Spawn the UI-tick waker thread once — CPUI's `App` trait has no
    /// background executor, so a plain thread wakes the window every
    /// [`UI_TICK`] (the GPUI host's 50 ms poll cadence). The flag stops
    /// it on window close; an already-queued wake after exit is a
    /// harmless no-op redraw request.
    fn start_ticker(&mut self, waker: Waker) {
        if self.ticker.is_some() {
            return;
        }
        let running = Arc::new(AtomicBool::new(true));
        let flag = Arc::clone(&running);
        std::thread::spawn(move || loop {
            std::thread::sleep(UI_TICK);
            if !flag.load(Ordering::Relaxed) {
                break;
            }
            waker.wake();
        });
        self.ticker = Some(running);
    }

    /// One UI-tick bridge pass — the `poll_bridge` analogue. Drains
    /// server frames into host state, declares the detail machine,
    /// resolves forensics attach-ledger entries on terminal traffic,
    /// buffers `rpc_result`s and feeds the probe's render/heartbeat
    /// clocks.
    fn poll_bridge(&mut self) {
        let model_changed = self.bridge.poll();

        // Declare the detail machine — `useMachineSelection` parity
        // (issue #705): without `machine_select` every session, `local`
        // included, stays summary-detail and delivers no canvas data.
        // The route's machine segment is the selection source until
        // #1006 wires real navigation; `None` means the local machine.
        let desired = match self.router.route() {
            ShellRoute::Workspace {
                machine: Some(machine),
                ..
            } => machine.clone(),
            _ => LOCAL_MACHINE.to_string(),
        };
        if self.declared_machine.as_deref() != Some(desired.as_str()) {
            // Codec-guarded like every client→bridge frame; only
            // declare once the frame is actually accepted.
            if self
                .bridge
                .send_client_frame(json!({
                    "type": "machine_select",
                    "machine": desired,
                }))
                .is_ok()
            {
                self.declared_machine = Some(desired);
            }
        }

        // Terminal-direction frames: no surface consumes them yet
        // (#1006), but the bounded queue must still drain — and the
        // forensics attach ledger resolves on data/close.
        let inbound = self.bridge.drain_terminal_inbound();
        {
            let mut f = self.forensics.lock().unwrap();
            for frame in &inbound {
                match frame {
                    TerminalInbound::Data { machine, pane_id, .. } => {
                        f.note_terminal_data(machine, pane_id);
                    }
                    TerminalInbound::Closed { machine, pane_id, .. } => {
                        f.note_terminal_closed(machine, pane_id);
                    }
                    _ => {}
                }
            }
        }

        // `rpc_result` tail for #1006 consumers — bounded, oldest sheds.
        for result in self.bridge.drain_rpc_results() {
            if self.rpc_results.len() >= RPC_RESULTS_MAX {
                self.rpc_results.pop_front();
            }
            self.rpc_results.push_back(result);
        }

        // Frame-due marks bridge/poll work that should have rendered —
        // cleared by `note_render` below; a due that outlives
        // `FRAME_STALL_MS` becomes a `frame_stall` event.
        {
            let mut f = self.forensics.lock().unwrap();
            if model_changed || !inbound.is_empty() {
                f.note_frame_due();
            }
            f.note_render();
        }

        // Heartbeat on its own cadence — the gap between calls is the
        // UI-thread-lag measurement (a blocked UI thread delays the
        // next heartbeat exactly like the TS `setInterval` analogue).
        if self.last_heartbeat.elapsed() >= FORENSICS_HEARTBEAT {
            self.last_heartbeat = Instant::now();
            self.forensics.lock().unwrap().heartbeat();
        }
    }
}

impl Default for ProductApp {
    fn default() -> Self {
        Self::new()
    }
}

impl App for ProductApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if !self.first_frame {
            self.first_frame = true;
            crate::startup::mark("view.firstFrame");
            self.start_ticker(ui.waker());
        }
        self.poll_bridge();

        let theme = ui.theme();
        let route_hash = self.router.current_hash().to_string();

        // Snapshot for the declared machine — real bridge data or an
        // honest empty state; #1006 composes the full canvas.
        let snapshot_machine = self
            .bridge
            .selected_machine()
            .or_else(|| self.declared_machine.clone())
            .unwrap_or_else(|| LOCAL_MACHINE.to_string());
        let snapshot = self.bridge.snapshots.get(&snapshot_machine);
        let machine_error = self.bridge.machine_errors.get(&snapshot_machine);

        ui.column()
            .fill()
            .bg(theme.background)
            .text_color(theme.foreground)
            .children(|ui| {
                // Topbar — 52px per `docs/design/app-shell.md` §1.3.
                ui.row()
                    .h(52.0)
                    .w_fill()
                    .px(16.0)
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.row().gap(8.0).items_center().children(|ui| {
                            ui.heading("hoxay");
                            ui.text("CPUI candidate")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                        });
                        ui.text(route_hash)
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    });

                // Body: sidebar + main canvas.
                ui.row().w_fill().h_fill().children(|ui| {
                    ui.column()
                        .w(256.0)
                        .h_fill()
                        .p(12.0)
                        .gap(8.0)
                        .bg(theme.surface)
                        .children(|ui| {
                            ui.text("Machines")
                                .text_sm()
                                .text_color(theme.muted_foreground);
                            // Real registry from `machines`/
                            // `machine_status` frames — `local` is
                            // synthesized by the host until the first
                            // frame lands, so this list is never
                            // fixture data.
                            for machine in &self.bridge.machines {
                                let id = machine.id.clone().unwrap_or_default();
                                let label = machine
                                    .label
                                    .clone()
                                    .or_else(|| machine.id.clone())
                                    .unwrap_or_else(|| "?".to_string());
                                let status = machine
                                    .status
                                    .clone()
                                    .unwrap_or_else(|| "unknown".to_string());
                                ui.row().gap(6.0).items_center().children(|ui| {
                                    ui.text(label).text_sm();
                                    ui.text(status)
                                        .text_sm()
                                        .text_color(theme.muted_foreground);
                                });
                                if let Some(error) = self.bridge.machine_errors.get(&id) {
                                    ui.text(error.as_str())
                                        .text_sm()
                                        .text_color(theme.danger);
                                }
                            }
                            if self.bridge.machines.is_empty() {
                                ui.text("No machines connected")
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                            }
                        });

                    ui.column()
                        .w_fill()
                        .h_fill()
                        .p(24.0)
                        .gap(12.0)
                        .children(|ui| {
                            ui.heading("Workspace");
                            match snapshot {
                                Some(snap) => {
                                    let workspaces =
                                        snap.workspaces.as_deref().unwrap_or(&[]);
                                    let tabs = snap.tabs.as_deref().unwrap_or(&[]);
                                    let panes = snap.panes.as_deref().unwrap_or(&[]);
                                    ui.text(format!(
                                        "{} workspace(s), {} tab(s), {} pane(s)",
                                        workspaces.len(),
                                        tabs.len(),
                                        panes.len()
                                    ));
                                    if let Some(focused) = &snap.focused_workspace_id {
                                        ui.text(format!("focused workspace: {focused}"))
                                            .text_sm()
                                            .text_color(theme.muted_foreground);
                                    }
                                    ui.text(
                                        "Shell composition lands in #1006; \
                                         this count view proves the bridge path.",
                                    )
                                    .text_sm()
                                    .text_color(theme.muted_foreground);
                                }
                                None => {
                                    ui.text(format!(
                                        "Waiting for the {snapshot_machine} session snapshot…"
                                    ))
                                    .muted();
                                    if let Some(error) = machine_error {
                                        ui.text(error.as_str())
                                            .text_sm()
                                            .text_color(theme.danger);
                                    } else {
                                        ui.text(
                                            "The bridge is connecting; the first \
                                             ready/snapshot frame replaces this state.",
                                        )
                                        .text_sm()
                                        .text_color(theme.muted_foreground);
                                    }
                                }
                            }
                        });
                });
            });
    }

    /// Stop the UI-tick waker thread when the last window closes —
    /// `App` exits after the last `close_requested` returns true.
    fn close_requested(&mut self, _window: Window) -> bool {
        if let Some(flag) = &self.ticker {
            flag.store(false, Ordering::Relaxed);
        }
        true
    }
}

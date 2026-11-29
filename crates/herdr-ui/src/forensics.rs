//! Stall forensics for the native GPUI host (issue #715) — the port of
//! the Electron renderer probe `src/lib/diagProbe.ts` (issue #649).
//!
//! #649's packaged-app soak showed intermittent >10 s windows where a
//! workspace switch never reflected. On the Electron path every *wait*
//! is bounded, so a recurrence means one of four layers stopped turning:
//! the UI thread, the UI→bridge hop, the bridge session, or herdr
//! itself. This module keeps just enough timestamped evidence to tell
//! them apart after the fact:
//!
//! - a bounded ring of probe events (navigations, stalls, stale
//!   ledgers),
//! - the set of in-flight bridge RPCs / attach subscribes with send
//!   timestamps,
//! - last-seen timestamps for navigations, bridge frames, snapshot
//!   pushes and rpc_results,
//! - a heartbeat measuring UI-thread lag (the `setInterval` analogue —
//!   a blocked main thread shows up here directly),
//! - a frame-due probe: bridge-driven repaints that should have
//!   rendered but did not.
//!
//! Stall-grade events append a full [`Forensics::dump_json`] snapshot
//! as one JSON line to `logs/diag.jsonl` under the profile config dir
//! (the `<userData>/logs/herdr-t3.log` analogue — `persist::config_dir`
//! resolves the same `herdr-t3` profile dir). Dumps are throttled; the
//! ring and ledgers are always current for [`Forensics::dump_json`]
//! callers (tests, diagnostics surfaces).
//!
//! Read-only diagnostics: nothing here gates, delays or alters app
//! behavior. All fields are metadata only — never terminal data,
//! prompts or RPC params.
//!
//! ## Steady-state cost
//!
//! - `note_bridge_frame`: one `HashMap` hit + counter per server frame
//!   (no allocation on the hot path).
//! - `note_rpc_sent`/`note_rpc_settled`: one map op per RPC — RPCs are
//!   action-paced, not per-frame.
//! - `heartbeat`: every 250 ms (4 Hz), a few integer compares plus a
//!   bounded sweep of the pending ledgers.
//! - `note_render`: three field writes per rendered frame.
//! - Ring pushes allocate only on probe events (navigations, stalls),
//!   never per frame.
//!
//! ## Semantics mapping vs `diagProbe.ts`
//!
//! | diagProbe.ts (Electron)          | forensics.rs (GPUI)                          |
//! |----------------------------------|----------------------------------------------|
//! | `events` ring (256)              | `events` ring (`MAX_EVENTS` = 2048)          |
//! | `pendingRpcs` map                | `pending_rpcs` (cap `MAX_PENDING_RPCS`)      |
//! | `noteRpcSent`/`noteRpcSettled`   | `note_rpc_sent`/`note_rpc_settled`           |
//! | `noteRpcTimeout` (client bound)  | `rpc_stale` sweep at `RPC_STALE_MS`          |
//! | `noteBridgeFrame` counters       | `note_bridge_frame` (same counter map)       |
//! | `noteSnapshotPush`               | `note_snapshot_push` (`ready`/`snapshot`)    |
//! | `noteRpcResult`                  | `note_rpc_result` (`rpc_result` frames)      |
//! | `noteNavigate`                   | `note_navigate` (workspace/machine select)   |
//! | 250 ms `setInterval` heartbeat   | 250 ms `spawn_forensics` task; lag = tick gap - interval |
//! | `event_loop_stall` (>1 s lag)    | `event_loop_stall` (same 1 s threshold)      |
//! | `observe_snapshot_bound`         | N/A — no observe() RPC on the native path    |
//! | `window.__herdrT3Diag.dump()`    | `AppView::forensics_diagnostics_json()` + `logs/diag.jsonl` dumps |
//! | `herdrT3.diag()` → userData log  | `write_dump` → `<config>/logs/diag.jsonl`    |
//! | (no analogue)                    | `pending_frames`: `subscribe_terminal` ledger, resolved by first `terminal_data`/`terminal_closed`/unsubscribe/detach |
//! | (no analogue)                    | `frame_due`/`note_render`: notify→render latency for bridge-driven repaints (`frame_stall`) |
//! | (no analogue)                    | `egress_pending`: AttachEgress queue depth sampled per heartbeat |
//!
//! Timestamps are monotonic milliseconds since probe start (`t` /
//! `uptimeMs`); `ts`/`now` are wall-clock unix ms derived from
//! `started_unix_ms + uptime` so log lines correlate with the rest of
//! the system clock.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use serde_json::{json, Map, Value};

/// Ring capacity — ~34 s of navigate/stall events at probe rates;
/// terminal traffic never enters the ring (counters only).
pub const MAX_EVENTS: usize = 2048;
/// Trailing events included in each dump.
pub const DUMP_EVENTS: usize = 64;
/// Pending-RPC ledger cap; oldest entry evicts past it (RPCs are
/// action-paced — 256 in flight means the ledger itself is the bug).
pub const MAX_PENDING_RPCS: usize = 256;
/// Pending-attach ledger cap (one subscribe per mounted pane; the
/// canvas never legitimately exceeds this).
pub const MAX_PENDING_FRAMES: usize = 256;
/// Heartbeat cadence — the TS `HEARTBEAT_MS`.
pub const HEARTBEAT_MS: u64 = 250;
/// UI-thread lag beyond this counts as a stall (TS `STALL_LAG_MS`).
pub const STALL_LAG_MS: u64 = 1_000;
/// Minimum spacing between forwarded stall events (TS
/// `STALL_EVENT_MIN_INTERVAL_MS`).
pub const STALL_EVENT_MIN_INTERVAL_MS: u64 = 1_000;
/// Trailing window over which the reported lag peak is computed (TS
/// `LAG_WINDOW_MS`).
pub const LAG_WINDOW_MS: u64 = 5_000;
/// Bridge-driven repaint due longer than this without a render is a
/// `frame_stall` — the native analogue of "the frame never turned".
pub const FRAME_STALL_MS: u64 = 500;
/// An RPC unanswered this long is swept as `rpc_stale` — the native
/// analogue of `noteRpcTimeout` (the bridge has no client-side RPC
/// bound, so the probe supplies the evidence instead).
pub const RPC_STALE_MS: u64 = 30_000;
/// A `subscribe_terminal` with no `terminal_data`/`terminal_closed`
/// this long is swept as `attach_stale`.
pub const SUBSCRIBE_STALE_MS: u64 = 15_000;
/// AttachEgress ops buffered across all panes beyond this is worth a
/// `egress_queue_high` event (promotion-pending input, issue #584).
pub const EGRESS_PENDING_WARN: usize = 512;
/// Minimum spacing between stall-triggered dump writes.
pub const DUMP_MIN_INTERVAL_MS: u64 = 5_000;
/// Log file name under `<config>/logs/` — the native analogue of
/// Electron's `<userData>/logs/herdr-t3.log` forwarding.
pub const DIAG_LOG_FILE: &str = "diag.jsonl";
/// Pending entries included in dumps (TS `pendingSnapshot` cap).
const PENDING_SNAPSHOT_MAX: usize = 12;

/// One ring-buffer entry. `t` is monotonic uptime ms; `fields` is a
/// JSON object of metadata (never payloads).
#[derive(Debug, Clone)]
pub struct ProbeEvent {
    pub t: u64,
    pub kind: String,
    pub fields: Map<String, Value>,
}

#[derive(Debug)]
struct PendingRpc {
    /// Frame type that carried the id (`rpc`, `plugin_call`, …).
    kind: String,
    /// Method label (`pane.focus`, `plugin_call:git.status`, …).
    method: String,
    /// Machine/target the request was routed to.
    peer: String,
    sent_at: u64,
}

#[derive(Debug)]
struct PendingFrame {
    kind: &'static str,
    machine: String,
    pane_id: String,
    sent_at: u64,
}

/// The probe. Single-threaded (UI thread) like the view it serves —
/// shared as `Arc<Mutex<Forensics>>`.
pub struct Forensics {
    /// Monotonic millisecond clock — `Instant`-backed in production,
    /// overridable for tests via [`Forensics::set_clock`].
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
    /// Wall-clock unix ms at probe start; `now`/`ts` fields derive from
    /// it so dumps correlate with the system clock.
    started_unix_ms: u64,
    events: VecDeque<ProbeEvent>,
    pending_rpcs: HashMap<String, PendingRpc>,
    /// Attach-direction frames awaiting a wire reply — currently only
    /// `subscribe_terminal` (resolved by first `terminal_data`,
    /// `terminal_closed`, unsubscribe or pane detach). Input/resize/
    /// mouse/scroll frames are fire-and-forget on protocol v22 and are
    /// deliberately not ledgered.
    ///
    /// Nested `machine → pane` so the per-frame resolve path
    /// ([`Self::note_frame_resolved`], hit by every `terminal_data` at
    /// attach cadence) looks up by `&str` with zero allocation — a flat
    /// `(String, String)` key would allocate two Strings per attach
    /// frame forever after the subscribe resolved (issue #741).
    pending_frames: HashMap<String, HashMap<String, PendingFrame>>,
    /// Last workspace/machine navigation.
    last_navigate_at: Option<u64>,
    last_navigate_target: Option<String>,
    /// Last inbound server frame (any type).
    last_bridge_frame_at: Option<u64>,
    bridge_frame_counts: HashMap<String, u64>,
    /// Last `ready`/`snapshot` push.
    last_snapshot_push_at: Option<u64>,
    last_snapshot_machine: Option<String>,
    /// Last `rpc_result` arrival of any id.
    last_rpc_result_at: Option<u64>,
    /// Heartbeat state.
    last_heartbeat_at: u64,
    lag_window_max_ms: u64,
    lag_window_start_at: u64,
    /// Per-kind throttle for stall events (TS throttles
    /// `event_loop_stall` forwarding; distinct stall kinds must not
    /// starve each other out of the ring).
    stall_event_at: HashMap<String, u64>,
    /// Frame-due probe: set when bridge/poll work requests a repaint,
    /// cleared by `note_render`.
    frame_due_since: Option<u64>,
    last_render_at: Option<u64>,
    render_count: u64,
    last_render_latency_ms: Option<u64>,
    last_frame_stall_event_at: Option<u64>,
    /// Latest + windowed-peak AttachEgress pending-op depth.
    egress_pending: usize,
    egress_pending_peak: usize,
    last_dump_at: Option<u64>,
    dumps_written: u64,
    dump_path: Option<PathBuf>,
}

impl Forensics {
    /// Production probe writing dumps to `dump_path` (`None` disables
    /// file output — fixture mounts without a persist dir stay
    /// hermetic; `dump_json` still works).
    pub fn new(dump_path: Option<PathBuf>) -> Self {
        let start = std::time::Instant::now();
        let started_unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self::with_clock(
            Box::new(move || start.elapsed().as_millis() as u64),
            started_unix_ms,
            dump_path,
        )
    }

    /// Clock-injecting constructor — tests drive time explicitly.
    pub(crate) fn with_clock(
        clock: Box<dyn Fn() -> u64 + Send + Sync>,
        started_unix_ms: u64,
        dump_path: Option<PathBuf>,
    ) -> Self {
        let now = (clock)();
        Self {
            clock,
            started_unix_ms,
            events: VecDeque::new(),
            pending_rpcs: HashMap::new(),
            pending_frames: HashMap::new(),
            last_navigate_at: None,
            last_navigate_target: None,
            last_bridge_frame_at: None,
            bridge_frame_counts: HashMap::new(),
            last_snapshot_push_at: None,
            last_snapshot_machine: None,
            last_rpc_result_at: None,
            last_heartbeat_at: now,
            lag_window_max_ms: 0,
            lag_window_start_at: now,
            stall_event_at: HashMap::new(),
            frame_due_since: None,
            last_render_at: None,
            render_count: 0,
            last_render_latency_ms: None,
            last_frame_stall_event_at: None,
            egress_pending: 0,
            egress_pending_peak: 0,
            last_dump_at: None,
            dumps_written: 0,
            dump_path,
        }
    }

    /// Test/diagnostic escape hatch: replace the monotonic clock
    /// (e.g. an `Rc<Cell<u64>>` the test advances). Production code
    /// never calls this.
    #[doc(hidden)]
    pub fn set_clock(&mut self, clock: Box<dyn Fn() -> u64 + Send + Sync>) {
        self.clock = clock;
    }

    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Wall-clock unix ms for dump correlation.
    fn unix_now(&self) -> u64 {
        self.started_unix_ms.saturating_add(self.now())
    }

    /* ------------------------------ event ring ------------------------- */

    fn push_event(&mut self, kind: &str, fields: Map<String, Value>) {
        self.events.push_back(ProbeEvent {
            t: self.now(),
            kind: kind.to_string(),
            fields,
        });
        while self.events.len() > MAX_EVENTS {
            self.events.pop_front();
        }
    }

    /// Record a stall-grade event: ring entry + throttled dump. The
    /// `event_loop_stall`-class signal — evidence must reach the log
    /// even when nobody is watching (the `herdrT3.diag()` forwarding
    /// analogue).
    fn stall_event(&mut self, kind: &str, fields: Map<String, Value>) {
        let now = self.now();
        let allowed = match self.stall_event_at.get(kind) {
            Some(&last) => now.saturating_sub(last) >= STALL_EVENT_MIN_INTERVAL_MS,
            None => true,
        };
        if allowed {
            self.stall_event_at.insert(kind.to_string(), now);
            self.push_event(kind, fields);
        }
        self.maybe_dump(kind);
    }

    /* ------------------------------ public API ------------------------- */

    /// Record a workspace/machine navigation — the `noteNavigate`
    /// analogue. Dedupes repeat selections like the TS hash check.
    pub fn note_navigate(&mut self, target: &str) {
        let now = self.now();
        self.last_navigate_at = Some(now);
        if self.last_navigate_target.as_deref() == Some(target) {
            return;
        }
        self.last_navigate_target = Some(target.to_string());
        let mut fields = Map::new();
        fields.insert("target".into(), json!(target));
        self.push_event("navigate", fields);
    }

    /// Record one inbound server frame type — counter + timestamp only
    /// (the `noteBridgeFrame` analogue; per-type counts, no ring
    /// entries, so attach-stream traffic stays cheap).
    pub fn note_bridge_frame(&mut self, ty: &str) {
        let now = self.now();
        self.last_bridge_frame_at = Some(now);
        // `get_mut` first: the hot path (terminal_data at attach
        // cadence) must not allocate a String key per frame.
        if let Some(count) = self.bridge_frame_counts.get_mut(ty) {
            *count += 1;
        } else {
            self.bridge_frame_counts.insert(ty.to_string(), 1);
        }
    }

    /// Record a `ready`/`snapshot` push — the `noteSnapshotPush`
    /// analogue.
    pub fn note_snapshot_push(&mut self, machine: &str) {
        self.last_snapshot_push_at = Some(self.now());
        self.last_snapshot_machine = Some(machine.to_string());
    }

    /// Record an `rpc_result` arrival of any id — distinguishes "no
    /// frames at all" from "frames but no answer".
    pub fn note_rpc_result(&mut self) {
        self.last_rpc_result_at = Some(self.now());
    }

    /// Register an outbound correlated client frame (`rpc`,
    /// `plugin_call`, `machine_*`) — the `noteRpcSent` analogue.
    /// `kind` is the frame type, `method` a short label, `peer` the
    /// target machine/host. Ids are opaque; params are never stored.
    pub fn note_rpc_sent(&mut self, id: &str, kind: &str, method: &str, peer: &str) {
        if id.is_empty() {
            return;
        }
        if self.pending_rpcs.len() >= MAX_PENDING_RPCS {
            // Evict the oldest — a full ledger means replies stopped
            // arriving; keep the newest evidence.
            if let Some(oldest) = self
                .pending_rpcs
                .iter()
                .min_by_key(|(_, p)| p.sent_at)
                .map(|(k, _)| k.clone())
            {
                self.pending_rpcs.remove(&oldest);
            }
        }
        self.pending_rpcs.insert(
            id.to_string(),
            PendingRpc {
                kind: kind.to_string(),
                method: method.to_string(),
                peer: peer.to_string(),
                sent_at: self.now(),
            },
        );
    }

    /// Clear an RPC waiter that settled (result arrived).
    pub fn note_rpc_settled(&mut self, id: &str) {
        self.pending_rpcs.remove(id);
    }

    /// Total pending attach frames across machines — the ledger cap
    /// and dump counters read this (nested map has no single `len`).
    fn pending_frame_count(&self) -> usize {
        self.pending_frames.values().map(HashMap::len).sum()
    }

    /// Register an attach-direction frame awaiting a wire reply —
    /// currently `subscribe_terminal`, resolved by the first
    /// `terminal_data` for the pane, a `terminal_closed`, an
    /// unsubscribe, or a detach. The pending-frame ledger analogue:
    /// send time, kind, peer.
    pub fn note_frame_sent(&mut self, kind: &'static str, machine: &str, pane_id: &str) {
        if self.pending_frame_count() >= MAX_PENDING_FRAMES {
            // Evict the oldest — a full ledger means replies stopped
            // arriving; keep the newest evidence.
            let oldest = self
                .pending_frames
                .iter()
                .flat_map(|(m, panes)| panes.iter().map(move |(p, f)| ((m.clone(), p.clone()), f.sent_at)))
                .min_by_key(|(_, sent_at)| *sent_at)
                .map(|(key, _)| key);
            if let Some((m, p)) = oldest {
                if let Some(panes) = self.pending_frames.get_mut(&m) {
                    panes.remove(&p);
                    if panes.is_empty() {
                        self.pending_frames.remove(&m);
                    }
                }
            }
        }
        let now = self.now();
        self.pending_frames
            .entry(machine.to_string())
            .or_default()
            .insert(
                pane_id.to_string(),
                PendingFrame {
                    kind,
                    machine: machine.to_string(),
                    pane_id: pane_id.to_string(),
                    sent_at: now,
                },
            );
    }

    /// Resolve/drop a pending attach frame for one pane (unsubscribe
    /// sent, pane detached, or attach ended). Hot path — runs once per
    /// inbound `terminal_data`/`terminal_closed`, so it must not
    /// allocate: the nested map resolves by `&str` (issue #741).
    pub fn note_frame_resolved(&mut self, machine: &str, pane_id: &str) {
        if let Some(panes) = self.pending_frames.get_mut(machine) {
            panes.remove(pane_id);
            if panes.is_empty() {
                self.pending_frames.remove(machine);
            }
        }
    }

    /// First `terminal_data` for a pane resolves its pending subscribe
    /// — proof the attach stream turned.
    pub fn note_terminal_data(&mut self, machine: &str, pane_id: &str) {
        self.note_frame_resolved(machine, pane_id);
    }

    /// `terminal_closed` resolves a pending subscribe as dropped (the
    /// attach slot ended before data flowed).
    pub fn note_terminal_closed(&mut self, machine: &str, pane_id: &str) {
        self.note_frame_resolved(machine, pane_id);
    }

    /// A bridge/poll-driven repaint was requested (`cx.notify` after
    /// drained frames). Cleared by [`Forensics::note_render`]; a due
    /// that outlives [`FRAME_STALL_MS`] is a `frame_stall`.
    pub fn note_frame_due(&mut self) {
        if self.frame_due_since.is_none() {
            self.frame_due_since = Some(self.now());
        }
    }

    /// A frame rendered — measure notify→render latency for
    /// bridge-driven repaints.
    pub fn note_render(&mut self) {
        let now = self.now();
        self.render_count += 1;
        self.last_render_at = Some(now);
        if let Some(due) = self.frame_due_since.take() {
            let latency = now.saturating_sub(due);
            self.last_render_latency_ms = Some(latency);
            let throttle_ok = match self.last_frame_stall_event_at {
                Some(last) => now.saturating_sub(last) >= STALL_EVENT_MIN_INTERVAL_MS,
                None => true,
            };
            if latency >= FRAME_STALL_MS && throttle_ok {
                self.last_frame_stall_event_at = Some(now);
                let mut fields = Map::new();
                fields.insert("dueAgeMs".into(), json!(latency));
                fields.insert("pendingRpcs".into(), json!(self.pending_rpcs.len()));
                self.stall_event("frame_stall", fields);
            }
        }
    }

    /// Latest AttachEgress pending-op depth across mounted panes —
    /// sampled by the heartbeat (queue-depth signal).
    pub fn note_egress_depth(&mut self, depth: usize) {
        self.egress_pending = depth;
    }

    /// The 250 ms heartbeat — call on the probe cadence. `gap` is the
    /// wall time since the previous call; lag beyond the interval is
    /// UI-thread/executor stall evidence (the `setInterval` analogue:
    /// a blocked thread delays the next tick).
    pub fn heartbeat(&mut self) {
        let now = self.now();
        let gap = now.saturating_sub(self.last_heartbeat_at);
        self.last_heartbeat_at = now;
        let lag = gap.saturating_sub(HEARTBEAT_MS);
        self.lag_window_max_ms = self.lag_window_max_ms.max(lag);
        self.egress_pending_peak = self.egress_pending_peak.max(self.egress_pending);
        if now.saturating_sub(self.lag_window_start_at) >= LAG_WINDOW_MS {
            self.lag_window_max_ms = 0;
            self.lag_window_start_at = now;
            self.egress_pending_peak = 0;
        }
        // Stale-ledger sweeps run before the stall checks so their
        // events are already in the ring when a same-tick stall dump
        // snapshots it.
        self.sweep_stale_rpcs(now);
        self.sweep_stale_frames(now);
        if lag >= STALL_LAG_MS {
            let mut fields = Map::new();
            fields.insert("lagMs".into(), json!(lag));
            fields.insert("pendingRpcs".into(), json!(self.pending_rpcs.len()));
            fields.insert("pendingFrames".into(), json!(self.pending_frame_count()));
            fields.insert("egressPending".into(), json!(self.egress_pending));
            self.stall_event("event_loop_stall", fields);
        }
        // Frame-due that never rendered — the notify was lost or the
        // render pass is stuck behind the stall the lag probe may have
        // just missed (e.g. stall shorter than the heartbeat gap).
        if let Some(due) = self.frame_due_since {
            let age = now.saturating_sub(due);
            let throttle_ok = match self.last_frame_stall_event_at {
                Some(last) => now.saturating_sub(last) >= STALL_EVENT_MIN_INTERVAL_MS,
                None => true,
            };
            if age >= FRAME_STALL_MS && throttle_ok {
                self.last_frame_stall_event_at = Some(now);
                let mut fields = Map::new();
                fields.insert("dueAgeMs".into(), json!(age));
                fields.insert("pendingRpcs".into(), json!(self.pending_rpcs.len()));
                self.stall_event("frame_stall", fields);
            }
        }
        if self.egress_pending > EGRESS_PENDING_WARN {
            let mut fields = Map::new();
            fields.insert("egressPending".into(), json!(self.egress_pending));
            fields.insert("peak".into(), json!(self.egress_pending_peak));
            self.stall_event("egress_queue_high", fields);
        }
    }

    /// Sweep RPCs unanswered past [`RPC_STALE_MS`] — the
    /// `noteRpcTimeout` analogue (one `rpc_stale` event per sweep,
    /// oldest-first detail capped).
    fn sweep_stale_rpcs(&mut self, now: u64) {
        let stale: Vec<(String, u64, String, String, String)> = self
            .pending_rpcs
            .iter()
            .filter(|(_, p)| now.saturating_sub(p.sent_at) >= RPC_STALE_MS)
            .map(|(id, p)| {
                (
                    id.clone(),
                    now.saturating_sub(p.sent_at),
                    p.kind.clone(),
                    p.method.clone(),
                    p.peer.clone(),
                )
            })
            .collect();
        if stale.is_empty() {
            return;
        }
        stale.iter().for_each(|(id, _, _, _, _)| {
            self.pending_rpcs.remove(id);
        });
        let mut fields = Map::new();
        fields.insert("count".into(), json!(stale.len()));
        fields.insert(
            "oldest".into(),
            Value::Array(
                stale
                    .iter()
                    .take(5)
                    .map(|(_, age, kind, method, peer)| {
                        json!({"kind": kind, "method": method, "peer": peer, "ageMs": age})
                    })
                    .collect(),
            ),
        );
        fields.insert("pendingRpcs".into(), json!(self.pending_snapshot()));
        self.stall_event("rpc_stale", fields);
    }

    /// Sweep attach subscribes unanswered past
    /// [`SUBSCRIBE_STALE_MS`] — the pending-frame ledger's drop path.
    fn sweep_stale_frames(&mut self, now: u64) {
        // Filter on `sent_at` before cloning keys — the sweep runs every
        // heartbeat and must stay allocation-free while nothing is stale.
        let stale: Vec<((String, String), u64)> = self
            .pending_frames
            .iter()
            .flat_map(|(machine, panes)| {
                panes.iter().filter_map(move |(pane, f)| {
                    let age = now.saturating_sub(f.sent_at);
                    (age >= SUBSCRIBE_STALE_MS).then(|| ((machine.clone(), pane.clone()), age))
                })
            })
            .collect();
        if stale.is_empty() {
            return;
        }
        for ((machine, pane), _) in &stale {
            self.note_frame_resolved(machine, pane);
        }
        let mut fields = Map::new();
        fields.insert("count".into(), json!(stale.len()));
        fields.insert(
            "oldest".into(),
            Value::Array(
                stale
                    .iter()
                    .take(5)
                    .map(|((machine, pane), age)| {
                        json!({"machine": machine, "paneId": pane, "ageMs": age})
                    })
                    .collect(),
            ),
        );
        self.stall_event("attach_stale", fields);
    }

    fn pending_snapshot(&self) -> Vec<Value> {
        let now = self.now();
        let mut pending: Vec<(&String, &PendingRpc)> = self.pending_rpcs.iter().collect();
        pending.sort_by_key(|(_, p)| p.sent_at);
        pending
            .into_iter()
            .take(PENDING_SNAPSHOT_MAX)
            .map(|(id, p)| {
                json!({
                    "id": id,
                    "kind": p.kind,
                    "method": p.method,
                    "peer": p.peer,
                    "ageMs": now.saturating_sub(p.sent_at),
                })
            })
            .collect()
    }

    fn pending_frame_snapshot(&self) -> Vec<Value> {
        let now = self.now();
        let mut pending: Vec<&PendingFrame> = self
            .pending_frames
            .values()
            .flat_map(HashMap::values)
            .collect();
        pending.sort_by_key(|f| f.sent_at);
        pending
            .into_iter()
            .take(PENDING_SNAPSHOT_MAX)
            .map(|f| {
                json!({
                    "kind": f.kind,
                    "machine": f.machine,
                    "paneId": f.pane_id,
                    "ageMs": now.saturating_sub(f.sent_at),
                })
            })
            .collect()
    }

    /* ------------------------------ dumps ------------------------------ */

    /// Stall dumps are throttled — a long stall must not turn the log
    /// into a write storm; the ring keeps full fidelity regardless.
    fn maybe_dump(&mut self, reason: &str) {
        let now = self.now();
        if let Some(last) = self.last_dump_at {
            if now.saturating_sub(last) < DUMP_MIN_INTERVAL_MS {
                return;
            }
        }
        self.write_dump(reason);
    }

    /// Append one JSON line to the dump log. Returns the path written,
    /// or `None` when no dump path is configured / the write failed
    /// (diagnostics never break the app). `dumps_written` counts
    /// attempts, not successes.
    pub fn write_dump(&mut self, reason: &str) -> Option<PathBuf> {
        self.dumps_written += 1;
        self.last_dump_at = Some(self.now());
        let Some(path) = self.dump_path.clone() else {
            return None;
        };
        let dump = self.dump_json(reason);
        let line = match serde_json::to_string(&dump) {
            Ok(line) => line,
            Err(_) => return None,
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        use std::io::Write;
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(mut f) => {
                if writeln!(f, "{line}").is_ok() {
                    Some(path)
                } else {
                    None
                }
            }
            Err(_) => None,
        }
    }

    /// Full probe state — the `diagDump()` analogue. `reason` labels
    /// the dump (`"manual"`, `"event_loop_stall"`, …).
    pub fn dump_json(&self, reason: &str) -> Value {
        let now = self.now();
        let age = |at: Option<u64>| at.map(|t| now.saturating_sub(t));
        let events: Vec<Value> = self
            .events
            .iter()
            .rev()
            .take(DUMP_EVENTS)
            .rev()
            .map(|e| {
                let mut obj = Map::new();
                obj.insert("t".into(), json!(e.t));
                obj.insert("ts".into(), json!(self.started_unix_ms.saturating_add(e.t)));
                obj.insert("kind".into(), json!(e.kind));
                for (k, v) in &e.fields {
                    obj.insert(k.clone(), v.clone());
                }
                Value::Object(obj)
            })
            .collect();
        json!({
            "now": self.unix_now(),
            "uptimeMs": now,
            "reason": reason,
            "pendingRpcs": self.pending_snapshot(),
            "pendingRpcCount": self.pending_rpcs.len(),
            "pendingFrames": self.pending_frame_snapshot(),
            "pendingFrameCount": self.pending_frame_count(),
            "lastNavigate": match self.last_navigate_at {
                Some(at) => json!({
                    "at": self.started_unix_ms.saturating_add(at),
                    "target": self.last_navigate_target,
                    "ageMs": now.saturating_sub(at),
                }),
                None => Value::Null,
            },
            "lastBridgeFrame": match self.last_bridge_frame_at {
                Some(at) => json!({
                    "at": self.started_unix_ms.saturating_add(at),
                    "ageMs": now.saturating_sub(at),
                }),
                None => Value::Null,
            },
            "bridgeFrameCounts": self.bridge_frame_counts,
            "lastSnapshotPush": match self.last_snapshot_push_at {
                Some(at) => json!({
                    "at": self.started_unix_ms.saturating_add(at),
                    "machine": self.last_snapshot_machine,
                    "ageMs": now.saturating_sub(at),
                }),
                None => Value::Null,
            },
            "lastRpcResultAgeMs": age(self.last_rpc_result_at),
            "eventLoopLagMs": self.lag_window_max_ms,
            "frame": {
                "renders": self.render_count,
                "lastRenderAgeMs": age(self.last_render_at),
                "lastRenderLatencyMs": self.last_render_latency_ms,
                "dueAgeMs": self.frame_due_since.map(|d| now.saturating_sub(d)),
            },
            "egressPending": self.egress_pending,
            "egressPendingPeak": self.egress_pending_peak,
            "dumpsWritten": self.dumps_written,
            "events": events,
        })
    }
}

#[cfg(test)]
mod tests {
    //! Artificial-delay injection: a manual clock advances time and
    //! `heartbeat()`/`note_render()` turns the injected gap into stall
    //! evidence + a dump file — the issue #715 acceptance test.

    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn manual() -> (Forensics, Arc<AtomicU64>, PathBuf) {
        let now = Arc::new(AtomicU64::new(0));
        let clock_now = Arc::clone(&now);
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "herdr-ui-forensics-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let path = dir.join("logs").join(DIAG_LOG_FILE);
        let f = Forensics::with_clock(
            Box::new(move || clock_now.load(Ordering::Relaxed)),
            1_700_000_000_000,
            Some(path.clone()),
        );
        (f, now, path)
    }

    fn dump_lines(path: &PathBuf) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    #[test]
    fn ring_is_bounded() {
        let (mut f, _, _) = manual();
        for i in 0..(MAX_EVENTS + 100) {
            let mut fields = Map::new();
            fields.insert("i".into(), json!(i));
            f.push_event("test", fields);
        }
        assert_eq!(f.events.len(), MAX_EVENTS);
        // Oldest evicted: first surviving event is i=100.
        assert_eq!(f.events.front().unwrap().fields["i"], json!(100));
    }

    #[test]
    fn rpc_ledger_settles_and_stale_sweep_dumps() {
        let (mut f, now, path) = manual();
        f.note_rpc_sent("r1", "rpc", "workspace.focus", "local");
        f.note_rpc_sent("r2", "plugin_call", "git.status", "local");
        assert_eq!(f.pending_rpcs.len(), 2);
        f.note_rpc_result();
        f.note_rpc_settled("r1");
        assert_eq!(f.pending_rpcs.len(), 1);
        // Advance past RPC_STALE_MS and heartbeat → rpc_stale + dump.
        // (The same heartbeat gap also trips event_loop_stall — both
        // are stall-grade; the first maybe_dump wins the reason slot,
        // so assert on the ring contents, not the dump reason.)
        now.store(RPC_STALE_MS + HEARTBEAT_MS + 1, Ordering::Relaxed);
        f.heartbeat();
        assert!(f.pending_rpcs.is_empty());
        let dumps = dump_lines(&path);
        assert_eq!(dumps.len(), 1);
        assert!(dumps[0]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "rpc_stale"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn event_loop_stall_injects_dump() {
        let (mut f, now, path) = manual();
        f.note_bridge_frame("snapshot");
        f.note_snapshot_push("local");
        f.note_navigate("local/w1");
        // First heartbeat at t=0 (gap 0). Advance 2 s → lag ≈ 1750 ms.
        now.store(2_000, Ordering::Relaxed);
        f.heartbeat();
        let dump = f.dump_json("check");
        assert!(dump["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "event_loop_stall"));
        assert!(dump["eventLoopLagMs"].as_u64().unwrap() >= STALL_LAG_MS);
        // The stall wrote a dump line.
        let dumps = dump_lines(&path);
        assert!(!dumps.is_empty());
        assert_eq!(dumps.last().unwrap()["reason"], json!("event_loop_stall"));
        assert_eq!(dumps.last().unwrap()["dumpsWritten"].as_u64().unwrap(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn frame_due_latency_and_stall() {
        let (mut f, now, path) = manual();
        f.note_frame_due();
        // Render within bound → latency recorded, no stall.
        now.store(100, Ordering::Relaxed);
        f.note_render();
        assert_eq!(f.last_render_latency_ms, Some(100));
        // Due again, render after FRAME_STALL_MS → frame_stall.
        f.note_frame_due();
        now.store(100 + FRAME_STALL_MS + 50, Ordering::Relaxed);
        f.note_render();
        assert!(f.events.iter().any(|e| e.kind == "frame_stall"));
        // Due that never renders → heartbeat flags it (advance past
        // the per-kind throttle too).
        f.note_frame_due();
        now.store(
            now.load(Ordering::Relaxed) + FRAME_STALL_MS + STALL_EVENT_MIN_INTERVAL_MS + 10,
            Ordering::Relaxed,
        );
        f.heartbeat();
        assert!(f.events.iter().filter(|e| e.kind == "frame_stall").count() >= 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn attach_subscribe_ledger_resolves_and_stale_sweeps() {
        let (mut f, now, path) = manual();
        f.note_frame_sent("subscribe_terminal", "local", "w1:p1");
        f.note_frame_sent("subscribe_terminal", "local", "w1:p2");
        assert_eq!(f.pending_frame_count(), 2);
        // First terminal_data resolves p1 only.
        f.note_terminal_data("local", "w1:p1");
        assert_eq!(f.pending_frame_count(), 1);
        // p2 goes stale → attach_stale.
        now.store(SUBSCRIBE_STALE_MS + HEARTBEAT_MS + 1, Ordering::Relaxed);
        f.heartbeat();
        assert_eq!(f.pending_frame_count(), 0);
        assert!(f.events.iter().any(|e| e.kind == "attach_stale"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    /// Issue #741: `terminal_data`/`terminal_closed` for panes with no
    /// pending subscribe resolve to a no-op — the hot path must not
    /// create ledger entries (or machine buckets) for unattached panes.
    #[test]
    fn resolve_without_pending_is_noop() {
        let (mut f, _, _) = manual();
        f.note_terminal_data("local", "w9:p9");
        f.note_terminal_data("local", "w9:p9");
        f.note_terminal_closed("other", "w1:p1");
        f.note_frame_resolved("local", "w9:p9");
        assert_eq!(f.pending_frame_count(), 0);
        assert!(f.pending_frames.is_empty());
        let dump = f.dump_json("manual");
        assert_eq!(dump["pendingFrameCount"], json!(0));
        assert_eq!(
            dump["pendingFrames"].as_array().unwrap().len(),
            0,
            "no phantom pending frames in dumps"
        );
    }

    #[test]
    fn navigate_dedupes_and_counts_frames() {
        let (mut f, _, _) = manual();
        f.note_navigate("local/w1");
        f.note_navigate("local/w1");
        f.note_navigate("local/w2");
        assert_eq!(f.events.iter().filter(|e| e.kind == "navigate").count(), 2);
        f.note_bridge_frame("terminal_data");
        f.note_bridge_frame("terminal_data");
        f.note_bridge_frame("rpc_result");
        assert_eq!(f.bridge_frame_counts["terminal_data"], 2);
        assert_eq!(f.bridge_frame_counts["rpc_result"], 1);
        let dump = f.dump_json("manual");
        assert_eq!(dump["pendingRpcCount"], json!(0));
        assert!(dump["lastNavigate"]["target"] == json!("local/w2"));
    }

    #[test]
    fn dump_without_path_still_counts() {
        let f = Forensics::with_clock(Box::new(|| 0u64), 0, None);
        let mut f = f;
        assert!(f.write_dump("manual").is_none());
        assert_eq!(f.dumps_written, 1);
    }
}

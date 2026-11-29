//! Bridge wiring for the product host (issue #618, SSH connect path
//! issue #646).
//!
//! Owns a `herdr_bridge::client_session::SessionHub` configured with
//! the production `ConnectFactory`: `local` sessions go through the
//! herdr socket connectors, saved SSH machines through
//! `herdr_bridge::ssh` (endpoint probing + `remote-api-bridge`/
//! `remote-client-bridge` ssh transports). The hub routes
//! `ClientFrame`s exactly like the TS `machine-manager`, and
//! `ServerFrame` JSON arrives on a channel the GPUI view drains on its
//! poll tick.
//!
//! Scope honesty:
//! - Remote machines use the same ssh transport as the TS bridge;
//!   machines whose endpoints cannot be resolved surface the TS
//!   failure classes (`auth_required`/`unreachable`/`incompatible`/
//!   `error`) rather than pretending a session exists.
//! - Terminal attach frames (`subscribe_terminal`, `terminal_data`,
//!   `terminal_closed`) are decoded and tracked (closed-pane set feeds
//!   the placeholder state) but no `TerminalLink` consumer exists yet —
//!   that is issue #620.
//! - Mutating RPCs the shell issues (`workspace.focus`, `tab.focus`,
//!   `pane.focus`, `machine_select`) go through the codec guard
//!   (`decode_client_frame`) — the same acceptance set the WS ingress
//!   applies.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

use crate::forensics::Forensics;
use crate::startup;
use herdr_bridge::client_session::{ClientSession, ConnectFactory, SessionHub, SessionHubOptions};
use herdr_bridge::io::Connector;
use herdr_bridge::machines::{self, MachineMetadata, SavedMachine};
use herdr_bridge::ssh::{self, EndpointResolver, SshTransport};
use herdr_bridge::local_connector;
use protocol_codec::{self, ClientFrame, MachineInfo, SessionSnapshot};
use serde_json::{json, Map, Value};

/// Machine id for the directly-connected herdr endpoint — mirrors
/// `LOCAL_MACHINE` in `client_session.rs` / `bridge-core.ts`.
pub const LOCAL_MACHINE: &str = "local";

/// Terminal-direction frames the view must consume (issue #641): the
/// attach stream's client-bound half, drained by `AppView` each poll.
/// `terminal_data` payloads arrive base64-encoded on the wire and are
/// decoded here — the surface only ever sees raw bytes.
/// One `rpc_result` server frame, kept for view-side correlation —
/// `id` matches the client `rpc` frame's id, `result` is the payload
/// on success (`None` on failure).
#[derive(Debug, Clone)]
pub struct RpcResultFrame {
    pub id: String,
    pub machine: String,
    pub ok: bool,
    pub result: Option<Value>,
    /// `error: {code, message, fields?}` payload on failure — plugin
    /// boundary failures carry the bounded contract extras here
    /// (issue #257); `None` on success.
    pub error: Option<Value>,
}

impl RpcResultFrame {
    /// `error.code` on failure — the plugin-boundary vocabulary
    /// (`plugin_*`, `machine_unavailable`, …) surfaces classify on.
    pub fn error_code(&self) -> Option<&str> {
        self.error.as_ref()?.get("code")?.as_str()
    }

    /// `error.message` on failure — rendered verbatim as detail.
    pub fn error_message(&self) -> Option<&str> {
        self.error.as_ref()?.get("message")?.as_str()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TerminalInbound {
    /// `terminal_data` — attach-stream bytes for one pane.
    Data {
        machine: String,
        pane_id: String,
        bytes: Vec<u8>,
    },
    /// `terminal_mouse_capture` — the pane's program toggled mouse
    /// reporting (herdr issue #169 surface flag).
    MouseCapture {
        machine: String,
        pane_id: String,
        enabled: bool,
    },
    /// `pane.scroll_changed` herdr event — the server-authoritative
    /// shared viewport moved (wheel, `pane.scroll`, another client).
    ScrollChanged {
        machine: String,
        pane_id: String,
        offset: i64,
        max: i64,
        viewport_rows: u32,
    },
    /// `terminal_closed` — the attach slot ended (pane exit, takeover,
    /// `machine_idle` on a summary downgrade, link failure).
    Closed {
        machine: String,
        pane_id: String,
        reason: String,
    },
}

/// Derive herdr's private client socket from the API socket path —
/// port of `clientSocketPath` in `server/client-link.ts`:
/// `herdr.sock` -> `herdr-client.sock` in the same directory,
/// `HERDR_CLIENT_SOCKET_PATH` overrides. Windows named-pipe mapping is
/// applied via `socket_address` (the `\\.\pipe\` marker rule).
pub fn client_socket_path() -> String {
    if let Ok(p) = std::env::var("HERDR_CLIENT_SOCKET_PATH") {
        if !p.trim().is_empty() {
            return herdr_bridge::socket_address(&p);
        }
    }
    let api = herdr_bridge::herdr_socket_path();
    // Same-dir stem swap as the TS helper (handles `/` and `\`).
    let (dir, base) = match api.rfind(['/', '\\']) {
        Some(i) => (&api[..=i], &api[i + 1..]),
        None => ("", api.as_str()),
    };
    let stem = base
        .strip_suffix(".sock")
        .or_else(|| base.strip_suffix(".SOCK"))
        .unwrap_or(base);
    herdr_bridge::socket_address(&format!("{dir}{stem}-client.sock"))
}

/// Everything the view needs from the bridge, drained per poll tick.
pub struct BridgeHost {
    hub: Arc<SessionHub>,
    /// ServerFrame JSON values emitted by sessions.
    frames: Receiver<Value>,
    /// Parsed per-machine snapshots (latest wins).
    pub snapshots: HashMap<String, SessionSnapshot>,
    /// `ready.capabilities` per machine (absent = none advertised).
    pub capabilities: HashMap<String, Vec<String>>,
    /// Machine registry as last reported by `machines` frames, with the
    /// local machine synthesized when absent.
    pub machines: Vec<MachineInfo>,
    /// Per-machine bridge errors (boot/connect/rpc failures).
    pub machine_errors: HashMap<String, String>,
    /// Pane → `terminal_closed` reason per machine. The mark is *not*
    /// permanent (issue #644): it clears on the same revival triggers
    /// the TS `PaneTerminal` resubscribes on — a `ready` frame (session
    /// (re)connect, the `connected` flip), a summary→full detail
    /// upgrade (`machine_idle` closes), a machine status transition to
    /// `online` (link recovery), and — view-side — a non-closed detach
    /// (workspace switch / pane leave, the TS unmount→remount path)
    /// or an explicit takeover.
    pub closed_panes: HashMap<String, HashMap<String, String>>,
    /// Terminal-direction frames queued for the view — drained via
    /// [`BridgeHost::drain_terminal_inbound`].
    terminal_inbound: VecDeque<TerminalInbound>,
    /// Server-authoritative scroll position per (machine, pane) —
    /// seeded from `panes[].scroll` in full snapshots and kept fresh by
    /// `pane.scroll_changed` events (issue #584 `ScrollInfo`).
    pane_scroll: HashMap<(String, String), (i64, i64)>,
    /// Machines whose session currently runs `SnapshotDetail::Summary`
    /// (issue #585 `machine_select` contract): their snapshots carry no
    /// canvas layout and no terminal delivery is expected — the view
    /// must not attach terminals for them.
    summary_machines: HashSet<String>,
    /// `rpc_result` frames queued for view-side consumers — the
    /// worktree branch index (issue #657) correlates on the request id;
    /// drained once per poll via [`BridgeHost::drain_rpc_results`].
    rpc_results: VecDeque<RpcResultFrame>,
    /// One-shot guard for the `bridge.ready` startup mark (issue #609).
    ready_marked: bool,
    /// Stall-forensics probe (issue #715) — shared with the view so
    /// RPC sends/results and inbound frame types land in the same
    /// ledger the heartbeat/dump reads. `None` in tests that build a
    /// bare host.
    forensics: Option<Arc<Mutex<Forensics>>>,
    /// Monotonic count of successfully parsed `ready`/`snapshot`
    /// frames — the view's deferred-focus gate waits for a bump so it
    /// acts on the post-mutation snapshot, not the stale pre-RPC canvas
    /// (issue #684).
    snapshot_seq: u64,
}

impl BridgeHost {
    /// Create the host and start the hub on a worker thread: the
    /// initial registry refresh (endpoints.json + ssh-metadata reads,
    /// probe/connect worker spawns — issue #609) must not block the UI
    /// thread before first frame. The refresh's connect of `local`
    /// then runs the connect factory on its own hub worker
    /// (`ClientSession::start` blocks on the initial `session.snapshot`
    /// fetch) and picks up saved SSH machines for probing/on-demand
    /// connect.
    pub fn start() -> Self {
        startup::mark("bridge.hostStart");
        let (tx, frames) = channel::<Value>();
        let send: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |v| {
            let _ = tx.send(v);
        });

        // Production wiring (issue #646): the same sources the TS
        // machine-manager uses — herdr's endpoints.json registry,
        // ssh-metadata cache, `ssh` transport with endpoint probing.
        let list_machines: Arc<dyn Fn() -> Vec<SavedMachine> + Send + Sync> =
            Arc::new(|| machines::load_saved_machines(&machines::system_env));
        let load_metadata: Arc<dyn Fn(&str) -> Option<MachineMetadata> + Send + Sync> =
            Arc::new(|id| machines::load_machine_metadata(id, &machines::system_env));
        let resolver = EndpointResolver::new(SshTransport::system());
        let ssh_connect = ssh::ssh_connect_factory(
            list_machines.clone(),
            load_metadata.clone(),
            resolver.clone(),
        );
        let ssh_probe = ssh::ssh_probe_fetcher(
            list_machines.clone(),
            load_metadata.clone(),
            resolver.clone(),
        );
        let ssh_plugins = ssh::ssh_plugin_host_resolver(
            list_machines.clone(),
            load_metadata.clone(),
            resolver,
        );
        // `local` keeps the direct socket connectors; every other
        // machine id goes through the ssh connect path. The hub only
        // invokes the factory for registry-known, enabled machines.
        let connect: ConnectFactory = Arc::new(move |machine, detail, send| {
            if machine == LOCAL_MACHINE {
                // ADR-0039 / issue #719: ensure the local herdr server is
                // running before connecting — hoxay launches but never
                // owns it. Runs on the hub worker thread (blocking is
                // expected there); a failure surfaces as the session's
                // normal boot error.
                herdr_bridge::lifecycle::ensure_local_server()?;
                let api: Arc<dyn Connector> = Arc::new(local_connector());
                let client: Arc<dyn Connector> =
                    Arc::new(herdr_bridge::io::SocketConnector::new(client_socket_path()));
                return ClientSession::start(api, client, machine.to_string(), detail, send);
            }
            ssh_connect(machine, detail, send)
        });
        let hub = Arc::new(SessionHub::with_options(
            send.clone(),
            SessionHubOptions {
                connect: Some(connect),
                list_machines: Some(list_machines),
                probe_snapshot: Some(ssh_probe),
                // ssh-metadata os → `MachineInfo.os` → the plugin
                // panel's remote platform verdict (issue #687).
                machine_metadata: Some(load_metadata),
                plugin_host: Some(ssh_plugins),
                ..Default::default()
            },
        ));
        // Issue #609: `SessionHub::start` runs the initial registry
        // `refresh()` synchronously — endpoints.json + per-machine
        // ssh-metadata file reads plus probe/connect worker spawns.
        // That IO must not sit between process spawn and the first
        // frame (the same reason `ClientSession::start`'s blocking
        // snapshot fetch already runs on a hub worker), so the whole
        // start — refresh and the 60 s timer thread — runs on a
        // dedicated thread. Frames still arrive on `frames` whenever
        // the connect factory's snapshot fetch completes.
        start_hub_deferred(hub.clone());

        Self {
            hub,
            frames,
            snapshots: HashMap::new(),
            capabilities: HashMap::new(),
            machines: vec![local_machine_info()],
            machine_errors: HashMap::new(),
            closed_panes: HashMap::new(),
            terminal_inbound: VecDeque::new(),
            pane_scroll: HashMap::new(),
            summary_machines: HashSet::new(),
            rpc_results: VecDeque::new(),
            ready_marked: false,
            forensics: None,
            snapshot_seq: 0,
        }
    }

    /// Attach the shared stall-forensics probe (issue #715) — the view
    /// owns it; the host records correlated client-frame sends and
    /// inbound frame arrivals against it.
    pub fn set_forensics(&mut self, forensics: Arc<Mutex<Forensics>>) {
        self.forensics = Some(forensics);
    }

    /// Drain pending frames/messages. Returns `true` when anything
    /// model-relevant changed (caller rebuilds `ShellModel` + notifies).
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(frame) = self.frames.try_recv() {
            changed |= self.handle_frame_value(&frame);
        }
        changed
    }

    /// Route a client→bridge action. `frame_json` must be a valid
    /// `ClientFrame` object (`{"type": ..., ...}`); it is decoded through
    /// `protocol_codec::decode_client_frame` — the same guard the WS
    /// ingress applies — then handed to the hub.
    pub fn send_client_frame(&self, frame_json: Value) -> Result<(), String> {
        let frame: ClientFrame = protocol_codec::decode_client_frame(&frame_json)?;
        self.hub.handle_frame(&frame);
        self.note_rpc_sent(&frame);
        Ok(())
    }

    /// Forensics pending-RPC ledger (issue #715): every client frame
    /// type whose result arrives on the `rpc_result` channel registers
    /// with send time/kind/peer. Ids and labels only — params are never
    /// recorded.
    fn note_rpc_sent(&self, frame: &ClientFrame) {
        let Some(forensics) = &self.forensics else {
            return;
        };
        let (id, kind, method, peer): (&str, &str, String, String) = match frame {
            ClientFrame::Rpc {
                id,
                method,
                machine,
                ..
            } => (
                id.as_str(),
                "rpc",
                method.clone(),
                machine.clone().unwrap_or_else(|| LOCAL_MACHINE.to_string()),
            ),
            ClientFrame::PluginCall {
                id,
                machine,
                plugin,
                command,
                ..
            } => (
                id.as_str(),
                "plugin_call",
                format!("{plugin}.{command}"),
                machine.clone().unwrap_or_else(|| LOCAL_MACHINE.to_string()),
            ),
            ClientFrame::PluginList { id, machine, .. } => (
                id.as_str(),
                "plugin_list",
                "plugin_list".to_string(),
                machine.clone().unwrap_or_else(|| LOCAL_MACHINE.to_string()),
            ),
            ClientFrame::MachineAdd { id, target, .. } => (
                id.as_str(),
                "machine_add",
                "machine_add".to_string(),
                target.clone(),
            ),
            ClientFrame::MachineRemove { id, machine, .. } => (
                id.as_str(),
                "machine_remove",
                "machine_remove".to_string(),
                machine.clone(),
            ),
            ClientFrame::MachineUpdate { id, machine, .. } => (
                id.as_str(),
                "machine_update",
                "machine_update".to_string(),
                machine.clone(),
            ),
            _ => return,
        };
        forensics
            .lock()
            .unwrap()
            .note_rpc_sent(id, kind, &method, &peer);
    }

    /// Convenience: `rpc` client frame for `machine`.
    pub fn rpc(&self, machine: &str, method: &str, params: Value) -> Result<(), String> {
        self.rpc_with_id(machine, method, params, &format!("ui-{}", uuidish()))
    }

    /// `rpc` with a caller-chosen request id — view-side consumers that
    /// correlate `rpc_result` frames (the worktree branch index,
    /// issue #657) need a known id up front.
    pub fn rpc_with_id(
        &self,
        machine: &str,
        method: &str,
        params: Value,
        id: &str,
    ) -> Result<(), String> {
        let mut frame = Map::new();
        frame.insert("type".into(), json!("rpc"));
        frame.insert("id".into(), json!(id));
        frame.insert("method".into(), json!(method));
        frame.insert("params".into(), params);
        frame.insert("machine".into(), json!(machine));
        self.send_client_frame(Value::Object(frame))
    }

    /// `plugin_call` client frame (ADR-0011) — one plugin contract
    /// command on `machine`; the result arrives as a correlated
    /// `rpc_result` (the plugin's JSON document on success, a coded
    /// `error` on failure). `args` maps to the frame's `args` array;
    /// `stdin` is written to the plugin CLI's stdin and closed
    /// immediately (bounded, never logged — issue #458); `timeout_ms`
    /// is omitted when `None`.
    pub fn plugin_call(
        &self,
        machine: &str,
        plugin: &str,
        command: &str,
        args: Vec<String>,
        stdin: Option<String>,
        timeout_ms: Option<u64>,
        id: &str,
    ) -> Result<(), String> {
        let mut frame = Map::new();
        frame.insert("type".into(), json!("plugin_call"));
        frame.insert("id".into(), json!(id));
        frame.insert("machine".into(), json!(machine));
        frame.insert("plugin".into(), json!(plugin));
        frame.insert("command".into(), json!(command));
        if !args.is_empty() {
            frame.insert(
                "args".into(),
                Value::Array(args.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(stdin) = stdin {
            frame.insert("stdin".into(), json!(stdin));
        }
        if let Some(ms) = timeout_ms {
            frame.insert("timeout_ms".into(), json!(ms));
        }
        self.send_client_frame(Value::Object(frame))
    }

    /// Count of `ready`/`snapshot` frames successfully parsed so far —
    /// bumped once per delivered snapshot (issue #684 deferred-focus
    /// gate).
    pub fn snapshot_seq(&self) -> u64 {
        self.snapshot_seq
    }

    /// Drain queued `rpc_result` frames (once per poll tick).
    pub fn drain_rpc_results(&mut self) -> Vec<RpcResultFrame> {
        self.rpc_results.drain(..).collect()
    }

    /// The machine the hub currently runs in full detail, if any.
    pub fn selected_machine(&self) -> Option<String> {
        self.hub.selected()
    }

    /// Select a workspace: `machine_select` when crossing machines,
    /// then `workspace.focus` — the same call pair `bridge.ts
    /// selectWorkspace` issues (herdr owns the actual focus change; the
    /// snapshot refetch confirms it). `current_machine` is the view's
    /// tracked selection so redundant `machine_select` frames are not
    /// sent for same-machine clicks.
    pub fn select_workspace(&self, machine: &str, workspace_id: &str, current_machine: &str) {
        if machine != current_machine {
            let _ = self.send_client_frame(json!({
                "type": "machine_select",
                "machine": machine,
            }));
        }
        let _ = self.rpc(
            machine,
            "workspace.focus",
            json!({ "workspace_id": workspace_id }),
        );
    }

    /// `tab.focus` for the content tab strip.
    pub fn focus_tab(&self, machine: &str, tab_id: &str) {
        let _ = self.rpc(machine, "tab.focus", json!({ "tab_id": tab_id }));
    }

    /// `pane.focus` for a canvas pane placeholder click.
    pub fn focus_pane(&self, machine: &str, pane_id: &str) {
        let _ = self.rpc(machine, "pane.focus", json!({ "pane_id": pane_id }));
        // Operator-role bookkeeping (issue #584): real input intent, not
        // a bare focus — but pane.focus is what the TS canvas issues on
        // click, so mirror it exactly.
    }

    /// Drain queued terminal-direction frames (attach stream data,
    /// mouse-capture flags, scroll reports, closes). Called once per
    /// poll tick by the view.
    pub fn drain_terminal_inbound(&mut self) -> Vec<TerminalInbound> {
        self.terminal_inbound.drain(..).collect()
    }

    /// Server-authoritative `(offset_from_bottom, max_offset_from_bottom)`
    /// for a pane, when known (snapshot seed or `pane.scroll_changed`).
    pub fn pane_scroll(&self, machine: &str, pane_id: &str) -> Option<(i64, i64)> {
        self.pane_scroll
            .get(&(machine.to_string(), pane_id.to_string()))
            .copied()
    }

    /// Whether `machine`'s session currently delivers summary-detail
    /// snapshots (issue #585) — summary machines get zero terminal
    /// delivery, so the view must not subscribe their panes.
    pub fn is_summary(&self, machine: &str) -> bool {
        self.summary_machines.contains(machine)
    }

    /// The session hub — pane-terminal egress closures capture the
    /// `Arc` so input ops can route `terminal_*` client frames without
    /// borrowing the view.
    pub fn hub(&self) -> Arc<SessionHub> {
        self.hub.clone()
    }

    /// Clear one pane's `terminal_closed` mark — the view-side half of
    /// attach revival (issue #644): takeover clicks and non-closed
    /// detaches (pane left the canvas, so a later return is a fresh
    /// mount like the TS unmount→remount path) call this so the next
    /// `sync_terminals` pass re-eligibles the pane.
    pub fn clear_closed(&mut self, machine: &str, pane_id: &str) {
        let empty = if let Some(panes) = self.closed_panes.get_mut(machine) {
            panes.remove(pane_id);
            panes.is_empty()
        } else {
            false
        };
        if empty {
            self.closed_panes.remove(machine);
        }
    }

    /// Record a `terminal_closed` mark without a wire frame — the
    /// view's test/diagnostic injection path (live hosts receive the
    /// real frame through [`BridgeHost::handle_frame_value`]).
    pub fn mark_closed(&mut self, machine: &str, pane_id: &str, reason: &str) {
        self.closed_panes
            .entry(machine.to_string())
            .or_default()
            .insert(pane_id.to_string(), reason.to_string());
    }

    /// Apply one ServerFrame JSON value. Returns whether model state
    /// changed.
    fn handle_frame_value(&mut self, v: &Value) -> bool {
        let ty = v.get("type").and_then(Value::as_str).unwrap_or("");
        // Forensics frame counter + timestamp (issue #715) — O(1),
        // allocation-free on the hot path.
        if let Some(forensics) = &self.forensics {
            forensics.lock().unwrap().note_bridge_frame(ty);
        }
        let machine = v
            .get("machine")
            .and_then(Value::as_str)
            .unwrap_or(LOCAL_MACHINE)
            .to_string();
        match ty {
            "ready" | "snapshot" => {
                if let Some(forensics) = &self.forensics {
                    forensics.lock().unwrap().note_snapshot_push(&machine);
                }
                // Issue #609: the first `ready` frame means the local
                // session's initial `session.snapshot` landed — the
                // spawn→bridge-ready leg of the startup contract.
                if ty == "ready" && !self.ready_marked {
                    self.ready_marked = true;
                    startup::mark("bridge.ready");
                }
                let Some(snap_v) = v.get("snapshot") else {
                    return false;
                };
                // `detail: "summary"` marks a demand-driven idle session
                // (issue #585): record it so the view never subscribes
                // terminals for a machine that delivers no terminal
                // stream. Full-detail frames clear the mark.
                if v.get("detail").and_then(Value::as_str) == Some("summary") {
                    self.summary_machines.insert(machine.clone());
                } else {
                    // A `ready` frame means a (re)started session — the
                    // TS `connected` flip that re-runs PaneTerminal's
                    // subscribe effect. A summary→full upgrade revives
                    // `machine_idle` closes the same way (issue #644).
                    let detail_upgrade = self.summary_machines.remove(&machine);
                    if ty == "ready" || detail_upgrade {
                        self.closed_panes.remove(&machine);
                    }
                }
                match protocol_codec::parse_session_snapshot(snap_v) {
                    Ok(snap) => {
                        self.seed_pane_scroll(&machine, &snap);
                        self.snapshots.insert(machine.clone(), snap);
                        self.snapshot_seq += 1;
                    }
                    Err(e) => {
                        self.machine_errors.insert(machine.clone(), e);
                        return true;
                    }
                }
                if ty == "ready" {
                    if let Some(caps) = v.get("capabilities").and_then(Value::as_array) {
                        self.capabilities.insert(
                            machine.clone(),
                            caps.iter()
                                .filter_map(|c| c.as_str().map(str::to_string))
                                .collect(),
                        );
                    }
                }
                true
            }
            "machines" => {
                if let Some(list) = v.get("machines").and_then(Value::as_array) {
                    let parsed: Vec<MachineInfo> = list
                        .iter()
                        .filter_map(|m| serde_json::from_value(m.clone()).ok())
                        .collect();
                    self.machines = merge_machines(&parsed);
                    return true;
                }
                false
            }
            "machine_status" => {
                if let Ok(info) = serde_json::from_value::<MachineInfo>(
                    v.get("machine").cloned().unwrap_or(Value::Null),
                ) {
                    if let Some(id) = info.id.clone() {
                        // Offline→online is the link-recovery signal —
                        // the same revival the TS subscribe effect gets
                        // from the `connected` prop flipping (issue #644).
                        // Steady-state `online` pushes (detail changes,
                        // refresh) must NOT clear: an `attached client`
                        // close would resubscribe-loop otherwise.
                        let was_online = self
                            .machines
                            .iter()
                            .find(|m| m.id.as_deref() == Some(id.as_str()))
                            .and_then(|m| m.status.as_deref())
                            == Some("online");
                        let now_online = info.status.as_deref() == Some("online");
                        upsert_machine(&mut self.machines, info, &id);
                        if now_online && !was_online {
                            self.closed_panes.remove(&id);
                        }
                        return true;
                    }
                }
                false
            }
            "rpc_result" => {
                // Queue every result for view-side consumers (the
                // worktree branch index correlates on `id`, issue
                // #657; the plugin panel on `plg-` ids, issue #668);
                // failed ones also surface as machine errors — except
                // plugin-scoped requests, whose failures are surface
                // data for the plugin panel, not machine health.
                let id = v
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                // Forensics: any rpc_result arrival + settle the
                // pending ledger entry for this id (issue #715).
                if let Some(forensics) = &self.forensics {
                    let mut f = forensics.lock().unwrap();
                    f.note_rpc_result();
                    f.note_rpc_settled(&id);
                }
                self.rpc_results.push_back(RpcResultFrame {
                    id: id.clone(),
                    machine: machine.clone(),
                    ok: v.get("ok").and_then(Value::as_bool).unwrap_or(false),
                    result: v.get("result").cloned(),
                    error: v.get("error").cloned(),
                });
                if v.get("ok").and_then(Value::as_bool) == Some(false)
                    && !id.starts_with(crate::plugins::PLUGIN_ID_PREFIX)
                {
                    let msg = v
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("rpc failed")
                        .to_string();
                    self.machine_errors.insert(machine, msg);
                    return true;
                }
                false
            }
            "terminal_closed" => {
                let pane = v.get("paneId").and_then(Value::as_str);
                if let Some(pane) = pane {
                    let reason = v
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("closed")
                        .to_string();
                    self.closed_panes
                        .entry(machine.clone())
                        .or_default()
                        .insert(pane.to_string(), reason.clone());
                    self.terminal_inbound.push_back(TerminalInbound::Closed {
                        machine: machine.clone(),
                        pane_id: pane.to_string(),
                        reason,
                    });
                    return true;
                }
                false
            }
            "terminal_data" => {
                let (Some(pane), Some(data)) = (
                    v.get("paneId").and_then(Value::as_str),
                    v.get("data").and_then(Value::as_str),
                ) else {
                    return false;
                };
                // Malformed base64 is dropped, never partially applied —
                // the same rule `terminal_input` decode applies
                // client-side (client_session.rs).
                let Some(bytes) = herdr_bridge::base64_decode(data) else {
                    return false;
                };
                self.terminal_inbound.push_back(TerminalInbound::Data {
                    machine: machine.clone(),
                    pane_id: pane.to_string(),
                    bytes,
                });
                // Terminal bytes are model-irrelevant for the shell
                // chrome: `poll_bridge` repaints via the non-empty
                // inbound drain, so returning `true` here would rebuild
                // the whole `ShellModel` on every attach frame (issue
                // #688 — the per-poll full-model rebuild under terminal
                // IO was pure waste).
                false
            }
            "terminal_mouse_capture" => {
                let (Some(pane), Some(enabled)) = (
                    v.get("paneId").and_then(Value::as_str),
                    v.get("enabled").and_then(Value::as_bool),
                ) else {
                    return false;
                };
                self.terminal_inbound
                    .push_back(TerminalInbound::MouseCapture {
                        machine: machine.clone(),
                        pane_id: pane.to_string(),
                        enabled,
                    });
                // Surface-only state — repaint rides the inbound drain
                // (issue #688), no model rebuild.
                false
            }
            "event" => self.handle_event_frame(v, &machine),
            // Anything else (rpc_result handled above, machine frames,
            // plugin results): no terminal-surface state.
            _ => false,
        }
    }

    /// `pane.scroll_changed` herdr events (issue #436): keep the
    /// server-authoritative scroll position fresh per pane and queue a
    /// `ScrollChanged` for the mounted surfaces to re-project against.
    /// Other event types are ignored — structure changes already arrive
    /// as snapshot refetches.
    fn handle_event_frame(&mut self, v: &Value, machine: &str) -> bool {
        // Wire shape (client_session.rs on_event):
        //   {"type":"event","machine":…,"event":{"event":"pane.scroll_changed",
        //     "data":{"pane_id":…,"scroll":{…}}}}
        let Some(inner) = v.get("event") else {
            return false;
        };
        if inner.get("event").and_then(Value::as_str) != Some("pane.scroll_changed") {
            return false;
        }
        let data = inner.get("data").cloned().unwrap_or(Value::Null);
        let pane_id = data.get("pane_id").and_then(Value::as_str);
        let scroll = data.get("scroll").cloned().unwrap_or(Value::Null);
        let (Some(pane_id), true) = (pane_id, scroll.is_object()) else {
            return false;
        };
        // Missing fields keep the previous position — the TS host's
        // `?? scrollInfo.current` merge (PaneTerminal.tsx).
        let stored = self
            .pane_scroll
            .get(&(machine.to_string(), pane_id.to_string()))
            .copied()
            .unwrap_or((0, 0));
        let num = |key: &str| -> Option<i64> {
            scroll
                .get(key)
                .and_then(Value::as_i64)
                .or_else(|| {
                    scroll
                        .get(key)
                        .and_then(Value::as_u64)
                        .map(|n| n as i64)
                })
        };
        let offset = num("offset_from_bottom").unwrap_or(stored.0);
        let max = num("max_offset_from_bottom").unwrap_or(stored.1);
        let viewport_rows = scroll
            .get("viewport_rows")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or(0);
        self.pane_scroll
            .insert((machine.to_string(), pane_id.to_string()), (offset, max));
        self.terminal_inbound
            .push_back(TerminalInbound::ScrollChanged {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
                offset,
                max,
                viewport_rows,
            });
        // Scroll reports move the surface viewport only — the shell
        // model carries no scroll state, so this must not trigger a
        // `rebuild_model` per wheel tick (issue #688).
        false
    }

    /// Seed `pane_scroll` from a full snapshot's `panes[].scroll` — the
    /// TS `session.snapshot` seed in `PaneTerminal` (issue #433/#436).
    /// Summary snapshots strip `scroll`, so nothing is seeded for them.
    fn seed_pane_scroll(&mut self, machine: &str, snap: &SessionSnapshot) {
        for pane in snap.panes.as_deref().unwrap_or(&[]) {
            let (Some(pane_id), Some(scroll)) = (&pane.pane_id, &pane.scroll) else {
                continue;
            };
            let offset = scroll
                .offset_from_bottom
                .as_ref()
                .and_then(|n| n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)))
                .unwrap_or(0);
            // `max_offset_from_bottom` rides the codec's flatten `extra`
            // map (PaneScrollInfo only types the two known fields).
            let max = scroll
                .extra
                .get("max_offset_from_bottom")
                .and_then(|n| n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)))
                .unwrap_or(0);
            self.pane_scroll
                .insert((machine.to_string(), pane_id.clone()), (offset, max));
        }
    }
}

impl Drop for BridgeHost {
    fn drop(&mut self) {
        self.hub.close();
    }
}

/// Run `SessionHub::start` — the initial registry `refresh()` plus the
/// 60 s refresh timer — on a worker thread (issue #609). The refresh
/// reads endpoints.json + per-machine ssh-metadata and spawns
/// probe/connect workers; that IO must not sit between process spawn
/// and the first frame. Extracted so tests can assert the deferred
/// start still delivers the initial `machines` frame.
fn start_hub_deferred(hub: Arc<SessionHub>) {
    std::thread::spawn(move || {
        startup::mark("bridge.hubStart");
        hub.start();
        startup::mark("bridge.hubStartDone");
    });
}

/// Monotonic-ish id source for client frames (the codec only requires
/// a string id; rpc_result correlation is not yet surfaced in the UI).
fn uuidish() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

/// Default local machine entry — synthesized so the sidebar always has
/// a group even before the first `machines` frame arrives.
fn local_machine_info() -> MachineInfo {
    serde_json::from_value(json!({
        "id": LOCAL_MACHINE,
        "label": "Local",
        "kind": "local",
        "enabled": true,
        "status": "connecting",
    }))
    .expect("static machine info")
}

/// Merge a `machines` frame into the registry, always keeping `local`
/// present (the hub's local session is not part of the remote registry
/// list in the TS bridge either — machine-manager adds it).
fn merge_machines(parsed: &[MachineInfo]) -> Vec<MachineInfo> {
    let mut out: Vec<MachineInfo> = parsed.to_vec();
    if !out.iter().any(|m| m.id.as_deref() == Some(LOCAL_MACHINE)) {
        out.insert(0, local_machine_info());
    }
    out
}

/// Insert or replace a machine by id, preserving order.
fn upsert_machine(list: &mut Vec<MachineInfo>, info: MachineInfo, id: &str) {
    if let Some(slot) = list.iter_mut().find(|m| m.id.as_deref() == Some(id)) {
        *slot = info;
    } else {
        list.push(info);
    }
}

#[cfg(test)]
mod tests {
    //! `terminal_closed` revival triggers (issue #644): the closed mark
    //! clears on the same events the TS `PaneTerminal` resubscribes on —
    //! `ready` (connected flip), summary→full detail upgrade
    //! (`machine_idle`), and an offline→online status transition — but
    //! never on steady-state traffic, which would resubscribe-loop an
    //! `attached client` refusal.

    use super::*;

    /// `bridge.ready` startup marks land in a process-global ring —
    /// serialize the tests that emit `ready` frames so counts stay
    /// deterministic under parallel test threads (issue #609).
    static READY_MARKS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn host() -> BridgeHost {
        let (_tx, frames) = channel::<Value>();
        let send: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(|_| {});
        BridgeHost {
            hub: Arc::new(SessionHub::new(send, None)),
            frames,
            snapshots: HashMap::new(),
            capabilities: HashMap::new(),
            machines: vec![local_machine_info()],
            machine_errors: HashMap::new(),
            closed_panes: HashMap::new(),
            terminal_inbound: VecDeque::new(),
            pane_scroll: HashMap::new(),
            summary_machines: HashSet::new(),
            rpc_results: VecDeque::new(),
            ready_marked: false,
            forensics: None,
            snapshot_seq: 0,
        }
    }

    fn snapshot_frame(detail: Option<&str>) -> Value {
        let mut frame = json!({
            "type": "snapshot",
            "snapshot": {
                "version": "22", "protocol": 22,
                "focused_workspace_id": "w1", "focused_tab_id": "w1:t1",
                "focused_pane_id": "w1:p1",
                "workspaces": [{
                    "workspace_id": "w1", "label": "ui-a", "number": 1,
                    "agent_status": "idle", "focused": true,
                    "pane_count": 1, "tab_count": 1, "active_tab_id": "w1:t1",
                    "worktree": null
                }],
                "tabs": [{
                    "tab_id": "w1:t1", "workspace_id": "w1", "label": "",
                    "number": 1, "agent_status": "idle", "focused": true,
                    "pane_count": 1
                }],
                "panes": [{
                    "pane_id": "w1:p1", "tab_id": "w1:t1", "workspace_id": "w1",
                    "agent_status": "idle", "focused": true, "revision": 1,
                    "terminal_id": "term-1"
                }],
                "agents": [],
                "layouts": []
            }
        });
        if let Some(d) = detail {
            frame["detail"] = json!(d);
        }
        frame
    }

    fn closed(host: &BridgeHost) -> bool {
        host.closed_panes
            .get(LOCAL_MACHINE)
            .is_some_and(|p| p.contains_key("w1:p1"))
    }

    #[test]
    fn terminal_closed_records_reason() {
        let mut h = host();
        assert!(h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "attached client"
        })));
        assert_eq!(
            h.closed_panes["local"]["w1:p1"],
            "attached client".to_string()
        );
        // The inbound queue carries the same close for the view.
        assert!(matches!(
            h.terminal_inbound.back(),
            Some(TerminalInbound::Closed { reason, .. }) if reason == "attached client"
        ));
    }

    #[test]
    fn steady_snapshot_does_not_clear_closed() {
        let mut h = host();
        h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "attached client"
        }));
        // Ordinary snapshot refetches must not revive — that would
        // resubscribe-loop an attach the server keeps refusing.
        h.handle_frame_value(&snapshot_frame(None));
        assert!(closed(&h));
    }

    #[test]
    fn ready_frame_clears_closed() {
        let _marks = READY_MARKS_LOCK.lock().unwrap();
        let mut h = host();
        h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "link failed"
        }));
        let mut ready = snapshot_frame(None);
        ready["type"] = json!("ready");
        h.handle_frame_value(&ready);
        assert!(!closed(&h));
    }

    #[test]
    fn detail_upgrade_clears_machine_idle_closes() {
        let mut h = host();
        // Summary downgrade closes every slot with `machine_idle`.
        h.handle_frame_value(&snapshot_frame(Some("summary")));
        h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "machine_idle"
        }));
        assert!(closed(&h));
        // Re-selecting the machine delivers a full-detail snapshot —
        // the upgrade revives the closed panes.
        h.handle_frame_value(&snapshot_frame(None));
        assert!(!closed(&h));
    }

    #[test]
    fn online_transition_clears_but_steady_online_does_not() {
        let mut h = host();
        h.handle_frame_value(&json!({
            "type": "machine_status", "machine": {"id": "local", "status": "offline"}
        }));
        h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "link failed"
        }));
        // offline → online: link recovered, revive.
        h.handle_frame_value(&json!({
            "type": "machine_status", "machine": {"id": "local", "status": "online"}
        }));
        assert!(!closed(&h));
        // A second online push (detail change, refresh) must NOT clear.
        h.handle_frame_value(&json!({
            "type": "terminal_closed", "machine": "local",
            "paneId": "w1:p1", "reason": "attached client"
        }));
        h.handle_frame_value(&json!({
            "type": "machine_status", "machine": {"id": "local", "status": "online"}
        }));
        assert!(closed(&h));
    }

    /// Issue #688: terminal-direction frames are surface-only — they
    /// must NOT report model-changed (that flag drives `rebuild_model`
    /// on every poll; under attach-stream traffic that was a full
    /// `ShellModel` rebuild per 50 ms tick). The repaint rides the
    /// inbound queue `poll_bridge` drains.
    #[test]
    fn terminal_frames_are_not_model_changes() {
        let mut h = host();
        assert!(!h.handle_frame_value(&json!({
            "type": "terminal_data", "machine": "local",
            "paneId": "w1:p1", "data": herdr_bridge::base64_encode(b"x")
        })));
        assert!(!h.handle_frame_value(&json!({
            "type": "terminal_mouse_capture", "machine": "local",
            "paneId": "w1:p1", "enabled": true
        })));
        assert!(!h.handle_frame_value(&json!({
            "type": "event", "machine": "local",
            "event": {"event": "pane.scroll_changed",
                "data": {"pane_id": "w1:p1",
                    "scroll": {"offset_from_bottom": 3, "max_offset_from_bottom": 9,
                        "viewport_rows": 24}}}
        })));
        // …but the frames still reached the inbound queue the view
        // drains for repaint + surface routing.
        assert_eq!(h.terminal_inbound.len(), 3);
        // Model-relevant frames still report changed.
        assert!(h.handle_frame_value(&snapshot_frame(None)));
    }

    #[test]
    fn clear_closed_removes_single_pane() {
        let mut h = host();
        h.mark_closed("local", "w1:p1", "attached client");
        h.mark_closed("local", "w1:p2", "pane exited");
        h.clear_closed("local", "w1:p1");
        let panes = &h.closed_panes["local"];
        assert!(!panes.contains_key("w1:p1"));
        assert!(panes.contains_key("w1:p2"));
        h.clear_closed("local", "w1:p2");
        assert!(!h.closed_panes.contains_key("local"));
    }

    /// Issue #609: the deferred hub start must not block its caller —
    /// `start_hub_deferred` returns immediately while the worker's
    /// initial `refresh()` still pushes the `machines` frame. No
    /// connect factory and no probe are configured, so nothing here
    /// touches a live herdr session (registry file reads only).
    #[test]
    fn hub_start_deferred_still_delivers_machines_frame() {
        use std::time::{Duration, Instant};

        let (tx, rx) = channel::<Value>();
        let send: Arc<dyn Fn(Value) + Send + Sync> =
            Arc::new(move |v| {
                let _ = tx.send(v);
            });
        let hub = Arc::new(SessionHub::new(send, None));
        start_hub_deferred(hub);

        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(v) if v.get("type").and_then(Value::as_str) == Some("machines") => break,
                Ok(_) => {}
                Err(_) => {
                    assert!(Instant::now() < deadline, "no machines frame within 10s");
                }
            }
        }
    }

    /// Issue #609: the `bridge.ready` startup mark fires exactly once,
    /// on the first `ready` frame — later `ready`/`snapshot` traffic
    /// and non-ready frames never re-mark.
    #[test]
    fn ready_mark_fires_once() {
        let _marks = READY_MARKS_LOCK.lock().unwrap();
        crate::startup::take_marks();
        let mut h = host();
        h.handle_frame_value(&json!({
            "type": "ready",
            "snapshot": {"version": "22", "protocol": 22,
                "workspaces": [], "tabs": [], "panes": []}
        }));
        h.handle_frame_value(&json!({
            "type": "snapshot",
            "snapshot": {"version": "22", "protocol": 22,
                "workspaces": [], "tabs": [], "panes": []}
        }));
        h.handle_frame_value(&json!({
            "type": "ready",
            "snapshot": {"version": "22", "protocol": 22,
                "workspaces": [], "tabs": [], "panes": []}
        }));
        let ready_marks = crate::startup::take_marks()
            .into_iter()
            .filter(|(stage, _)| stage == "bridge.ready")
            .count();
        assert_eq!(ready_marks, 1);
    }
}

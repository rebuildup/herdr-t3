//! Product-side plugin surface data host (issue #1006, parent #940).
//!
//! Drives the ported surface stores (`machines.rs` and siblings) through
//! real bridge traffic — `plugin_list` discovery → `capability` →
//! `list`/`probe` `plugin_call`s — correlating `rpc_result` frames by
//! request id, exactly the chain `src/shell/machines.ts`
//! `refreshMachines`/`machinesCapability` run in the Electron client.
//!
//! Frame-driven, not async: [`SurfaceDataHost::poll`] drains
//! `BridgeHost::drain_rpc_results` once per UI frame and advances each
//! surface's state machine; sends go through `send_client_frame` /
//! `plugin_call` with caller-chosen ids recorded in `pending`.
//!
//! Currently wired: `machines.surface` — the pattern the remaining 15
//! surfaces follow (per-surface store + step enum + props builder).

use std::collections::HashMap;

use herdr_bridge::plugins::{plugin_herdr_skew, PluginListEntry};
use serde_json::{json, Map, Value};

use crate::bridge_host::{BridgeHost, RpcResultFrame};
use crate::machines::{
    capability_ok, classify_machines_error, error_text, machines_capability_from_doc,
    machines_list_args, machines_list_from_doc, machines_probe_args, machines_probe_from_doc,
    MachinesMachineState, MachinesMachineStatus, MachinesStore, MachinesSurfaceState,
    MACHINES_PLUGIN_ID,
};

/// One in-flight bridge call awaiting its `rpc_result`.
#[derive(Debug)]
enum PendingCall {
    /// `plugin_list` step of the machines refresh chain.
    MachinesPluginList { machine: String },
    /// `capability` step — follows a successful plugin_list gate.
    MachinesCapability { machine: String },
    /// `list` step — terminal read of the refresh chain.
    MachinesList { machine: String },
    /// `probe --all` — user-initiated live probe (MachinesSurfaceState).
    MachinesProbeAll { machine: String },
    /// `probe <selector>` — one saved machine's live probe.
    MachinesRowProbe { machine: String, selector: String },
}

/// Contract verdict carried between the capability and list steps —
/// `apply_list`/`apply_list_error` need the ready pair back.
#[derive(Debug, Clone)]
struct MachinesFlow {
    contract: String,
    version: String,
}

/// All product surface data. One instance lives on `ProductApp`;
/// `poll` runs once per frame before render.
#[derive(Default)]
pub struct SurfaceDataHost {
    machines: MachinesStore,
    /// `MachinesSurfaceState` per host machine — the surface-local
    /// useState slots (probing_all, row probes).
    machines_ui: HashMap<String, MachinesSurfaceState>,
    /// Machines refresh chains in flight (capability→list contract
    /// verdict stashed for the list step).
    machines_flow: HashMap<String, MachinesFlow>,
    /// request id → pending call.
    pending: HashMap<String, PendingCall>,
    next_id: u64,
}

impl SurfaceDataHost {
    pub fn new() -> Self {
        Self::default()
    }

    fn call_id(&mut self, prefix: &str) -> String {
        self.next_id += 1;
        format!("surf-{prefix}-{}", self.next_id)
    }

    /* ------------------------- per-frame pump ------------------------ */

    /// Drain rpc_results and advance surface state machines. Call once
    /// per frame after `bridge.poll()`. Frames this host did not claim
    /// (no matching `pending` entry — `lnk-` pane links, `wt-` worktree
    /// fetches, `ui-` fire-and-forget calls) pass through untouched for
    /// the other per-frame consumers to filter by prefix.
    pub fn poll(&mut self, bridge: &mut BridgeHost, passthrough: &mut Vec<RpcResultFrame>) {
        for frame in bridge.drain_rpc_results() {
            if !self.pending.contains_key(&frame.id) {
                passthrough.push(frame);
                continue;
            }
            self.handle_rpc_result(&frame, bridge);
        }
    }

    /// Ensure the machines surface for `machine` has fresh data —
    /// the TS surface's mount effect: refresh when due and not already
    /// in flight.
    pub fn ensure_machines(&mut self, bridge: &BridgeHost, machine: &str, now_ms: u64) {
        if !self.machines.refresh_due(machine, now_ms) || self.machines.is_refreshing(machine)
        {
            return;
        }
        if !self.machines.begin_refresh(machine, now_ms) {
            return;
        }
        let id = self.call_id("machines-list");
        self.pending.insert(
            id.clone(),
            PendingCall::MachinesPluginList {
                machine: machine.to_string(),
            },
        );
        let frame = json!({
            "type": "plugin_list",
            "id": id,
            "machine": machine,
        });
        let _ = bridge.send_client_frame(frame);
    }

    /// `MachinesSurfaceState` for the surface's host machine.
    pub fn machines_ui(&mut self, machine: &str) -> &mut MachinesSurfaceState {
        self.machines_ui
            .entry(machine.to_string())
            .or_insert_with(|| MachinesSurfaceState::new(machine))
    }

    /// Store row for props building (read-only view).
    pub fn machines_state(&self, machine: &str) -> MachinesMachineState {
        self.machines.state_or_loading(machine)
    }

    /// `refreshing` prop — a refresh chain is in flight for `machine`.
    pub fn machines_refreshing(&self, machine: &str) -> bool {
        self.machines.is_refreshing(machine)
    }

    /// User actions from the rendered surface's click events.
    /// `click:Refresh machines` re-runs the chain; `click:Probe all`
    /// and row `click:Probe` issue live probes.
    pub fn machines_action(&mut self, bridge: &BridgeHost, machine: &str, event: &str, now_ms: u64) {
        match event {
            "click:Refresh machines" => {
                self.machines.end_refresh(machine);
                self.ensure_machines(bridge, machine, now_ms);
            }
            "click:Probe all" => self.start_probe_all(bridge, machine),
            // Row probes carry the saved-machine id via the button's
            // `eventId` (`click:Probe:{id}`); the accessible name stays
            // "Probe"/"Probing…".
            e if e.starts_with("click:Probe:") => {
                let selector = &e["click:Probe:".len()..];
                if !selector.is_empty() {
                    self.start_row_probe(bridge, machine, selector);
                }
            }
            _ => {}
        }
    }

    fn start_probe_all(&mut self, bridge: &BridgeHost, machine: &str) {
        let ui = self.machines_ui(machine);
        if ui.probing_all {
            return;
        }
        ui.probing_all = true;
        ui.probe_error = None;
        let id = self.call_id("machines-probe");
        self.pending.insert(
            id.clone(),
            PendingCall::MachinesProbeAll {
                machine: machine.to_string(),
            },
        );
        let _ = bridge.plugin_call(
            machine,
            MACHINES_PLUGIN_ID,
            "probe",
            machines_probe_args(None),
            None,
            Some(120_000),
            &id,
        );
    }

    /// `probeRow(id)` — one saved machine's live probe. The selector is
    /// the saved-machine id (the TS passes `item.machine.id`).
    fn start_row_probe(&mut self, bridge: &BridgeHost, machine: &str, selector: &str) {
        let ui = self.machines_ui(machine);
        if ui.row_probe(selector).busy {
            return;
        }
        ui.row_probe(selector).busy = true;
        ui.row_probe(selector).error = None;
        let id = self.call_id("machines-probe-row");
        self.pending.insert(
            id.clone(),
            PendingCall::MachinesRowProbe {
                machine: machine.to_string(),
                selector: selector.to_string(),
            },
        );
        let _ = bridge.plugin_call(
            machine,
            MACHINES_PLUGIN_ID,
            "probe",
            machines_probe_args(Some(selector)),
            None,
            Some(120_000),
            &id,
        );
    }

    /* ------------------------- rpc_result routing -------------------- */

    fn handle_rpc_result(&mut self, frame: &RpcResultFrame, bridge: &BridgeHost) {
        let Some(pending) = self.pending.remove(&frame.id) else {
            return;
        };
        match pending {
            PendingCall::MachinesPluginList { machine } => {
                self.machines_plugin_list_result(&machine, frame, bridge);
            }
            PendingCall::MachinesCapability { machine } => {
                self.machines_capability_result(&machine, frame, bridge);
            }
            PendingCall::MachinesList { machine } => {
                self.machines_list_result(&machine, frame);
            }
            PendingCall::MachinesProbeAll { machine } => {
                self.machines_probe_result(&machine, frame, bridge, true);
            }
            PendingCall::MachinesRowProbe { machine, selector } => {
                self.machines_row_probe_result(&machine, &selector, frame, bridge);
            }
        }
    }

    /// Step 1 — `plugin_list` entries; gate chain mirrors
    /// `refreshMachines`: not_installed → disabled → skew → capability.
    fn machines_plugin_list_result(
        &mut self,
        machine: &str,
        frame: &RpcResultFrame,
        bridge: &BridgeHost,
    ) {
        if !frame.ok {
            let (code, detail) = rpc_error_parts(frame);
            self.machines.apply_refresh_failed(machine, &code, &detail);
            return;
        }
        let entries = plugin_entries_from_doc(frame.result.as_ref());
        let entry = entries.iter().find(|e| e.plugin_id == MACHINES_PLUGIN_ID);
        match entry {
            None => {
                self.machines.apply_unavailable(
                    machine,
                    crate::machines::MachinesUnavailableReason::NotInstalled,
                    None,
                );
                self.machines.end_refresh(machine);
            }
            Some(e) if !e.enabled => {
                self.machines.apply_unavailable(
                    machine,
                    crate::machines::MachinesUnavailableReason::Disabled,
                    Some(e.plugin_id.clone()),
                );
                self.machines.end_refresh(machine);
            }
            Some(e) => {
                // ADR-0011 §10 skew — host herdr version from the
                // machine registry, same source the TS reads.
                let host_version = bridge
                    .machines
                    .iter()
                    .find(|m| m.id.as_deref() == Some(machine))
                    .and_then(|m| m.version.clone());
                if let Some(detail) =
                    plugin_herdr_skew(e.min_herdr_version.as_deref(), host_version.as_deref())
                {
                    self.machines.apply_unavailable(
                        machine,
                        crate::machines::MachinesUnavailableReason::Incompatible,
                        Some(detail),
                    );
                    self.machines.end_refresh(machine);
                    return;
                }
                let id = self.call_id("machines-cap");
                self.pending.insert(
                    id.clone(),
                    PendingCall::MachinesCapability {
                        machine: machine.to_string(),
                    },
                );
                let _ = bridge.plugin_call(
                    machine,
                    MACHINES_PLUGIN_ID,
                    "capability",
                    Vec::new(),
                    None,
                    None,
                    &id,
                );
            }
        }
    }

    /// Step 2 — `capability` document; contract miss → unavailable,
    /// verdict → `apply_ready_kept` then the `list` call.
    fn machines_capability_result(
        &mut self,
        machine: &str,
        frame: &RpcResultFrame,
        bridge: &BridgeHost,
    ) {
        if !frame.ok {
            let (code, detail) = rpc_error_parts(frame);
            self.machines.apply_refresh_failed(machine, &code, &detail);
            return;
        }
        let doc = frame.result.clone().unwrap_or(Value::Null);
        match capability_ok(&doc) {
            None => {
                let detail = doc
                    .get("contract")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                self.machines.apply_unavailable(
                    machine,
                    crate::machines::MachinesUnavailableReason::Incompatible,
                    detail,
                );
                self.machines.end_refresh(machine);
            }
            Some((contract, version)) => {
                let capability = machines_capability_from_doc(&doc);
                self.machines.apply_ready_kept(
                    machine,
                    contract.clone(),
                    version.clone(),
                    capability,
                );
                self.machines_flow.insert(
                    machine.to_string(),
                    MachinesFlow { contract, version },
                );
                let id = self.call_id("machines-list2");
                self.pending.insert(
                    id.clone(),
                    PendingCall::MachinesList {
                        machine: machine.to_string(),
                    },
                );
                let _ = bridge.plugin_call(
                    machine,
                    MACHINES_PLUGIN_ID,
                    "list",
                    machines_list_args(),
                    None,
                    None,
                    &id,
                );
            }
        }
    }

    /// Step 3 — `list` document; success readies with the report,
    /// failure keeps the ready row and sets `listError`.
    fn machines_list_result(&mut self, machine: &str, frame: &RpcResultFrame) {
        let flow = self
            .machines_flow
            .get(machine)
            .cloned()
            .unwrap_or(MachinesFlow {
                contract: String::new(),
                version: String::new(),
            });
        if !frame.ok {
            let (code, detail) = rpc_error_parts(frame);
            let (reason, detail) = classify_machines_error(&code, &detail);
            self.machines.apply_list_error(
                machine,
                flow.contract,
                flow.version,
                error_text(reason, &detail),
            );
            self.machines.end_refresh(machine);
            return;
        }
        let doc = frame.result.clone().unwrap_or(Value::Null);
        match machines_list_from_doc(&doc) {
            Some(report) => {
                self.machines.apply_list(
                    machine,
                    flow.contract,
                    flow.version,
                    report,
                );
            }
            None => {
                // `badOutput("list")` — unrecognized document.
                self.machines.apply_list_error(
                    machine,
                    flow.contract.clone(),
                    flow.version.clone(),
                    error_text(
                        crate::machines::MachinesUnavailableReason::Error,
                        "unrecognized list document",
                    ),
                );
            }
        }
        self.machines.end_refresh(machine);
    }

    /// Probe result — outcomes are data; the plugin already recorded
    /// last-known metadata, so the surface re-lists to pick it up
    /// (the TS probe flow ends with a refresh). An `ok` frame whose
    /// document fails `machinesProbeFromDoc` is the TS `badOutput`
    /// throw, surfaced through the same classify path.
    fn machines_probe_result(
        &mut self,
        machine: &str,
        frame: &RpcResultFrame,
        bridge: &BridgeHost,
        all: bool,
    ) {
        let ui = self.machines_ui(machine);
        if all {
            ui.probing_all = false;
            ui.probe_error = probe_frame_error(frame);
        }
        // A settled probe refreshes the list so last-known metadata
        // shows — same as the TS post-probe refresh.
        self.ensure_machines(bridge, machine, u64::MAX);
    }

    /// Row probe result — `probeRow` writes `{busy:false, error}` on
    /// the row slot; `errorText(e)` is `classifyMachinesError`.
    fn machines_row_probe_result(
        &mut self,
        machine: &str,
        selector: &str,
        frame: &RpcResultFrame,
        bridge: &BridgeHost,
    ) {
        let ui = self.machines_ui(machine);
        let row = ui.row_probe(selector);
        row.busy = false;
        row.error = probe_frame_error(frame);
        self.ensure_machines(bridge, machine, u64::MAX);
    }

    /* ------------------------- props building ------------------------ */

    /// `MachinesSurfaceFixture` props JSON built from the live store —
    /// the product leg of the fixture contract. Field names match the
    /// component's `FixtureProps` serde shape verbatim.
    pub fn machines_props(&mut self, machine: &str) -> Value {
        let state = self.machines.state_or_loading(machine);
        let status = match &state.status {
            MachinesMachineStatus::Loading => json!({ "kind": "loading" }),
            MachinesMachineStatus::Ready { contract, version } => json!({
                "kind": "ready",
                "contract": contract,
                "version": version,
            }),
            MachinesMachineStatus::Unavailable { reason, detail } => json!({
                "kind": "unavailable",
                "reason": reason.as_str(),
                "detail": detail,
            }),
        };
        let capability = state.capability.as_ref().map(|c| {
            let mut commands: Vec<String> = c.commands.iter().cloned().collect();
            commands.sort();
            json!({
                "contract": c.contract,
                "contractStatus": c.contract_status,
                "version": c.version,
                "commands": commands,
                "notes": c.notes,
            })
        });
        let list = state.list.as_ref().map(|l| {
            json!({
                "total": l.total,
                "machines": l.machines.iter().map(|item| json!({
                    "machine": {
                        "id": item.machine.id,
                        "label": item.machine.label,
                        "target": item.machine.target,
                        "session": item.machine.session,
                        "enabled": item.machine.enabled,
                        "selected": item.machine.selected,
                    },
                    "lastProbe": item.last_probe.as_ref().map(probe_json),
                })).collect::<Vec<_>>(),
                "stateFile": l.state_file,
                "generatedAt": l.generated_at,
            })
        });
        // Snapshot the surface-local slots up front — `machines_ui`
        // holds a &mut borrow, `is_refreshing` needs &self.machines.
        let (probing_all, probe_error, row_probes) = {
            let ui = self.machines_ui(machine);
            (
                ui.probing_all,
                ui.probe_error.clone(),
                ui.row_probes
                    .iter()
                    .map(|(id, r)| (id.clone(), (r.busy, r.error.clone())))
                    .collect::<Vec<_>>(),
            )
        };
        let row_probes = row_probes
            .into_iter()
            .map(|(id, (busy, error))| (id, json!({ "busy": busy, "error": error })))
            .collect::<Map<String, Value>>();
        let refreshing = self.machines.is_refreshing(machine);
        json!({
            "state": {
                "status": status,
                "capability": capability,
                "list": list,
                "listError": state.list_error,
            },
            "refreshing": refreshing,
            "probingAll": probing_all,
            "probeError": probe_error,
            "rowProbes": Value::Object(row_probes),
        })
    }
}

/* --------------------------- free helpers ---------------------------- */

/// `(code, detail)` from an rpc_result error payload — the
/// `plugin_boundary_reason` vocabulary classifies on `code`.
fn rpc_error_parts(frame: &RpcResultFrame) -> (String, String) {
    let code = frame.error_code().unwrap_or("plugin_error").to_string();
    let detail = frame
        .error_message()
        .unwrap_or(code.as_str())
        .to_string();
    (code, detail)
}

/// `plugin_list` result doc → entries (the `herdr-ui` PluginEntry
/// parse rule: skip rows missing `plugin_id`/`plugin_root`).
fn plugin_entries_from_doc(doc: Option<&Value>) -> Vec<PluginListEntry> {
    let plugins = doc
        .and_then(|d| d.get("plugins"))
        .and_then(Value::as_array);
    let Some(plugins) = plugins else {
        return Vec::new();
    };
    plugins
        .iter()
        .filter_map(|v| {
            let plugin_id = v.get("plugin_id").and_then(Value::as_str)?;
            let plugin_root = v.get("plugin_root").and_then(Value::as_str)?;
            if plugin_id.is_empty() || plugin_root.is_empty() {
                return None;
            }
            Some(PluginListEntry {
                plugin_id: plugin_id.to_string(),
                name: v
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(plugin_id)
                    .to_string(),
                version: v
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                enabled: v.get("enabled").and_then(Value::as_bool) != Some(false),
                plugin_root: plugin_root.to_string(),
                description: v
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                min_herdr_version: v
                    .get("min_herdr_version")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                platforms: v
                    .get("platforms")
                    .and_then(Value::as_array)
                    .filter(|p| !p.is_empty())
                    .and_then(|p| {
                        p.iter()
                            .map(|v| v.as_str().map(str::to_string))
                            .collect::<Option<Vec<_>>>()
                    }),
            })
        })
        .collect()
}

/// Probe outcome for a settled frame — `None` on a parseable `ok`
/// document, else the `errorText(e)` string the surface renders.
/// `ok` + unrecognized doc = TS `badOutput("probe")`.
fn probe_frame_error(frame: &RpcResultFrame) -> Option<String> {
    if !frame.ok {
        let (code, detail) = rpc_error_parts(frame);
        let (reason, detail) = classify_machines_error(&code, &detail);
        return Some(error_text(reason, &detail));
    }
    let doc = frame.result.clone().unwrap_or(Value::Null);
    if machines_probe_from_doc(&doc).is_none() {
        let (reason, detail) = classify_machines_error(
            "plugin_bad_output",
            "machines plugin returned an unrecognized probe document",
        );
        return Some(error_text(reason, &detail));
    }
    None
}

fn probe_json(p: &crate::machines::MachinesProbe) -> Value {
    json!({
        "state": p.state,
        "probedAt": p.probed_at,
        "reachable": p.reachable,
        "serverVersion": p.server_version,
        "protocol": p.protocol,
        "pluginSurface": p.plugin_surface,
        "plugins": p.plugins.as_ref().map(|ps| ps.iter().map(|p| json!({
            "id": p.id, "name": p.name, "version": p.version,
        })).collect::<Vec<_>>()),
        "pluginSurfaceError": p.plugin_surface_error,
        "errorKind": p.error_kind,
        "error": p.error,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ok: bool, result: Value) -> RpcResultFrame {
        RpcResultFrame {
            id: "t".to_string(),
            machine: "local".to_string(),
            ok,
            result: Some(result),
            error: None,
        }
    }

    fn probe_doc() -> Value {
        json!({
            "command": "probe",
            "total": 1,
            "results": [{
                "machine_id": "web-1",
                "state": "ok",
                "probed_at": "2026-01-03T00:00:00Z",
                "reachable": true,
                "server_version": "0.9.0",
                "protocol": 2,
                "plugin_surface": "supported",
                "plugins": [],
                "plugin_surface_error": null,
                "error_kind": null,
                "error": null
            }],
            "state_file": "/state/machines.json",
            "generated_at": "2026-01-03T00:00:00Z"
        })
    }

    #[test]
    fn probe_frame_error_ok_doc_is_none() {
        assert_eq!(probe_frame_error(&frame(true, probe_doc())), None);
    }

    #[test]
    fn probe_frame_error_bad_doc_is_bad_output() {
        // `ok` + unrecognized document = TS `badOutput("probe")`.
        let err = probe_frame_error(&frame(true, json!({"command": "list"}))).unwrap();
        assert!(err.contains("unrecognized probe document"), "{err}");
    }

    #[test]
    fn probe_frame_error_failed_frame_classifies() {
        let mut f = frame(false, Value::Null);
        f.error = Some(json!({"code": "machine_unavailable", "message": "ssh down"}));
        let err = probe_frame_error(&f).unwrap();
        assert!(err.contains("machine_unavailable") || err.contains("ssh down"), "{err}");
    }
}

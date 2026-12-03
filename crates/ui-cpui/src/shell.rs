//! Product shell composition (issue #1006, parent #940, slice D).
//!
//! Composes the app shell — sidebar (machines + workspaces), tabstrip
//! and pane grid — from live [`BridgeHost`] snapshots and [`Router`]
//! state. This is real product state, never fixture data: every row is
//! derived from the latest `session.snapshot` per machine and every
//! activation goes through the same bridge calls the Electron client
//! makes (`select_workspace`, `focus_tab`, `focus_pane`).
//!
//! Terminal pixels are not rendered yet: pane cells show identity +
//! status chrome and reserve the interior for the `TerminalAttach`
//! mount that lands with the terminal slice of #1006.

use cpui::{CursorIcon, Ui};
use protocol_codec::{PaneInfo, SessionSnapshot, TabInfo, WorkspaceInfo};
use serde_json::Number;

use crate::bridge_host::BridgeHost;
use crate::mount::MountCx;
use crate::right_panel::{scope_key, RightPanelStore};
use crate::router::{Router, ShellRoute};
use crate::surface_data::SurfaceDataHost;
use crate::terminal_host::TerminalHost;
use crate::tokens::tokens;

/// View-side shell state. Everything else is derived per frame from
/// `BridgeHost` + `Router`, so this stays small: the machine the user
/// last picked in the sidebar (the route only carries machine+workspace
/// once a workspace is selected).
pub struct ShellView {
    /// Sidebar machine pick — survives route changes that do not name a
    /// machine (e.g. `#/`). `None` = follow the route / first machine.
    picked_machine: Option<String>,
    /// ⌘B sidebar visibility — the Electron `AppShell` toggle.
    sidebar_open: bool,
    /// Effective machine resolved on the last `ui` pass — the palette
    /// reads it for workspace actions without re-deriving the route.
    machine: String,
    /// Docked right-panel state (#1006) — persisted surface store,
    /// plugin surface data host, and the component mount context the
    /// ported surface fixtures render through.
    pub panel: PanelState,
}

/// Right-panel composition state — the Electron `RightPanel` docked
/// column driven by `RightPanelStore` (persisted per scope) plus the
/// `SurfaceDataHost` that feeds each surface's ported component real
/// plugin/rpc data.
pub struct PanelState {
    pub store: RightPanelStore,
    pub data: SurfaceDataHost,
    /// Mount context for surface components — rebuilt only when the
    /// theme flips so per-component input state survives frames.
    cx: MountCx,
    cx_dark: bool,
    started: std::time::Instant,
}

impl PanelState {
    fn new() -> Self {
        PanelState {
            store: RightPanelStore::load(crate::local_storage::LocalStorage::load()),
            data: SurfaceDataHost::new(),
            cx: MountCx::new(tokens(true), true),
            cx_dark: true,
            started: std::time::Instant::now(),
        }
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    fn ensure_cx(&mut self, dark: bool) {
        if dark != self.cx_dark {
            self.cx = MountCx::new(tokens(dark), dark);
            self.cx_dark = dark;
        }
    }
}

impl ShellView {
    pub fn new() -> Self {
        Self {
            picked_machine: None,
            sidebar_open: true,
            machine: "local".into(),
            panel: PanelState::new(),
        }
    }

    /// ⌘B chord — toggles the sidebar column (and its divider).
    pub fn toggle_sidebar(&mut self) {
        self.sidebar_open = !self.sidebar_open;
    }

    /// Effective machine from the last render — `"local"` until the
    /// first `ui` pass resolves the registry.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// `(machine, pane_id)` for the focused pane — the
    /// `pane.focus_direction` chord target. `None` until a snapshot
    /// reports `focused_pane_id` (the Electron handler also returns
    /// early without one, letting the keys pass through).
    pub fn focused_pane(&self, bridge: &BridgeHost) -> Option<(String, String)> {
        let snapshot = bridge.snapshots.get(&self.machine)?;
        let pane_id = snapshot.focused_pane_id.clone()?;
        Some((self.machine.clone(), pane_id))
    }

    /// Render the whole shell below the topbar.
    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        bridge: &mut BridgeHost,
        router: &mut Router,
        host: &mut TerminalHost,
    ) {
        let theme = ui.theme();
        let (route_machine, is_settings) = match router.route() {
            ShellRoute::Workspace { machine, .. } => (machine.clone(), false),
            ShellRoute::Settings { .. } => (None, true),
        };
        let route = ShellRoute::Workspace {
            machine: route_machine,
            workspace_id: None,
        };
        let machine = self.effective_machine(bridge, &route).to_string();
        self.machine = machine.clone();
        // Surface data pump — rpc_result correlation advances each
        // open surface's store before render reads it.
        self.panel.data.poll(bridge);
        let snapshot = bridge.snapshots.get(&machine);
        let focused_workspace = snapshot
            .and_then(|s| s.focused_workspace_id.clone())
            .unwrap_or_default();
        let scope = scope_key(&machine, &focused_workspace);
        let dark = ui.theme().is_dark();

        ui.row().w_fill().h_fill().children(|ui| {
            let picked = &mut self.picked_machine;
            let open = self.sidebar_open;
            if open {
                sidebar(ui, bridge, &machine, picked, snapshot, router);
                // Vertical divider between sidebar and canvas.
                ui.column().w(1.0).h_fill().bg(theme.border);
            }
            if is_settings {
                settings_panel(ui);
            } else {
                workspace_canvas(ui, &*bridge, &machine, snapshot, host);
            }
            // Docked right panel — sibling of the canvas column like
            // the Electron `RightPanel` (surfaces are tabs, never
            // modal; the terminal stays live).
            right_panel(ui, &mut self.panel, bridge, &machine, &scope, dark);
        });
        // Per-frame terminal pass: inbound feed, subscribe lifecycle,
        // pointer/key routing, pump — after every mount_element ran so
        // the visible set is fresh.
        host.frame(ui, bridge);
    }

    /// Effective machine: route machine → sidebar pick → first registry
    /// machine → `"local"` (the synthesized registry entry).
    fn effective_machine(&self, bridge: &BridgeHost, route: &ShellRoute) -> String {
        if let ShellRoute::Workspace {
            machine: Some(machine),
            ..
        } = route
        {
            return machine.clone();
        }
        if let Some(picked) = &self.picked_machine {
            return picked.clone();
        }
        bridge
            .machines
            .first()
            .and_then(|m| m.id.clone())
            .unwrap_or_else(|| "local".into())
    }
}

impl Default for ShellView {
    fn default() -> Self {
        Self::new()
    }
}

/* ------------------------------ row helpers --------------------------- */

/// Clickable sidebar/canvas row: rounded hover surface, pointer cursor,
/// returns whether it was activated this frame.
fn clickable_row(
    ui: &mut Ui<'_>,
    selected: bool,
    content: impl FnOnce(&mut Ui<'_>),
) -> bool {
    let theme = ui.theme();
    let row = ui
        .row()
        .w_fill()
        .px(8.0)
        .py(6.0)
        .rounded(6.0)
        .items_center()
        .gap(6.0)
        .when(selected, |r| r.bg(theme.accent.alpha(0.15)))
        .hover(|s| s.bg(theme.accent.alpha(0.08)));
    let (_, response) = row.children_with_response(|ui| content(ui));
    if response.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    response.clicked()
}

fn number_label(n: Option<&Number>) -> Option<String> {
    n.and_then(|n| n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)))
        .map(|v| v.to_string())
}

/* --------------------------------- sidebar ---------------------------- */

#[allow(clippy::too_many_arguments)]
fn sidebar(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    picked_machine: &mut Option<String>,
    snapshot: Option<&SessionSnapshot>,
    router: &mut Router,
) {
    let theme = ui.theme();
    ui.column()
        .w(256.0)
        .h_fill()
        .p(12.0)
        .gap(4.0)
        .bg(theme.surface)
        .children(|ui| {
            ui.text("Machines")
                .text_sm()
                .text_color(theme.muted_foreground);
            for info in &bridge.machines {
                let id = info.id.clone().unwrap_or_else(|| "local".into());
                let label = info
                    .label
                    .clone()
                    .or_else(|| info.id.clone())
                    .unwrap_or_else(|| "local".into());
                let status = info.status.clone().unwrap_or_default();
                let selected = id == machine;
                if clickable_row(ui, selected, |ui| {
                    ui.text(label.clone()).text_sm();
                    if !status.is_empty() {
                        ui.text(format!("· {status}"))
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    }
                }) {
                    *picked_machine = Some(id.clone());
                }
            }

            // Section separator (no margin API — fixed-height spacer).
            ui.column()
                .w_fill()
                .h(9.0)
                .justify_center()
                .children(|ui| {
                    ui.column().w_fill().h(1.0).bg(theme.border);
                });

            ui.text("Workspaces")
                .text_sm()
                .text_color(theme.muted_foreground);
            let workspaces: Vec<&WorkspaceInfo> = snapshot
                .and_then(|s| s.workspaces.as_ref())
                .map(|w| w.iter().collect())
                .unwrap_or_default();
            if workspaces.is_empty() {
                ui.text("No workspaces")
                    .text_sm()
                    .text_color(theme.muted_foreground);
            }
            for ws in workspaces {
                workspace_row(ui, bridge, machine, ws, router);
            }
        });
}

fn workspace_row(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    ws: &WorkspaceInfo,
    router: &mut Router,
) {
    let theme = ui.theme();
    let ws_id = ws.workspace_id.clone().unwrap_or_default();
    if ws_id.is_empty() {
        return;
    }
    let label = ws
        .label
        .clone()
        .or_else(|| ws.workspace_id.clone())
        .unwrap_or_else(|| "workspace".into());
    let title = match number_label(ws.number.as_ref()) {
        Some(n) => format!("{n}. {label}"),
        None => label,
    };
    let agent_status = ws.agent_status.clone().unwrap_or_default();
    let focused = ws.focused.unwrap_or(false);
    if clickable_row(ui, focused, |ui| {
        ui.text(title).text_sm();
        if !agent_status.is_empty() {
            ui.text(format!("· {agent_status}"))
                .text_sm()
                .text_color(theme.muted_foreground);
        }
    }) {
        bridge.select_workspace(machine, &ws_id, machine);
        router.navigate(&Router::workspace_hash(machine, &ws_id));
    }
}

/* ------------------------------ main canvas --------------------------- */

fn settings_panel(ui: &mut Ui<'_>) {
    ui.column()
        .w_fill()
        .h_fill()
        .p(24.0)
        .gap(12.0)
        .children(|ui| {
            ui.heading("Settings");
            ui.text(
                "Settings sections are ported as surfaces (#939); product \
                 wiring into this route lands with the #1006 settings \
                 commit.",
            )
            .muted();
        });
}

fn workspace_canvas(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    snapshot: Option<&SessionSnapshot>,
    host: &mut TerminalHost,
) {
    let theme = ui.theme();
    ui.column().w_fill().h_fill().children(|ui| {
        workspace_header(ui, bridge, machine, snapshot);
        tabstrip(ui, bridge, machine, snapshot);
        ui.column().w_fill().h(1.0).bg(theme.border);
        pane_grid(ui, bridge, machine, snapshot, host);
    });
}

/// Workspace content header — the Electron `WorkspaceHeader` 52px
/// information content: breadcrumb (`machine › workspace`) and the
/// focused pane's title/status. Drag-region chrome, the overflow
/// action menu and zoom controls are surface/dialog scope; the
/// tabstrip renders separately below (Electron nests it in this row,
/// CPUI keeps it a sibling until pane actions land).
fn workspace_header(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    snapshot: Option<&SessionSnapshot>,
) {
    let theme = ui.theme();
    let machine_label = bridge
        .machines
        .iter()
        .find(|m| m.id.as_deref() == Some(machine))
        .and_then(|m| m.label.clone().or_else(|| m.id.clone()))
        .unwrap_or_else(|| machine.to_string());

    let focused_ws = snapshot.and_then(|s| {
        let id = s.focused_workspace_id.as_deref()?;
        s.workspaces
            .as_ref()?
            .iter()
            .find(|w| w.workspace_id.as_deref() == Some(id))
    });
    let ws_title = focused_ws
        .map(|w| {
            let label = w
                .label
                .clone()
                .or_else(|| w.workspace_id.clone())
                .unwrap_or_else(|| "workspace".into());
            match number_label(w.number.as_ref()) {
                Some(n) => format!("{n}. {label}"),
                None => label,
            }
        })
        .unwrap_or_else(|| "No workspace".into());

    let focused_pane = snapshot.and_then(|s| {
        s.panes
            .as_ref()?
            .iter()
            .find(|p| p.focused.unwrap_or(false))
    });
    let pane_title = focused_pane.and_then(|p| {
        p.title
            .clone()
            .or_else(|| p.label.clone())
            .or_else(|| p.terminal_title.clone())
    });
    let pane_status = focused_pane
        .and_then(|p| p.agent_status.clone())
        .unwrap_or_default();

    ui.row()
        .w_fill()
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .children(|ui| {
            // Breadcrumb: machine › workspace.
            ui.row().gap(6.0).items_center().children(|ui| {
                ui.text(machine_label).text_sm().text_color(theme.muted_foreground);
                ui.text("›").text_sm().text_color(theme.muted_foreground);
                ui.text(ws_title).text_sm().font_medium();
            });
            ui.spacer();
            // Focused pane identity — the Electron header tooltip's
            // static content (title + agent status).
            if let Some(title) = pane_title {
                ui.row().gap(6.0).items_center().children(|ui| {
                    ui.text(title).text_sm().text_color(theme.muted_foreground);
                    if !pane_status.is_empty() {
                        ui.text(format!("· {pane_status}"))
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    }
                });
            }
        });
    ui.column().w_fill().h(1.0).bg(theme.border);
}

/// Tab pills for the focused workspace — the Electron `TabStrip`
/// information content (drag/rename/context-menu chrome is surface
/// scope, not composition).
fn tabstrip(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    snapshot: Option<&SessionSnapshot>,
) {
    let theme = ui.theme();
    let Some(snapshot) = snapshot else {
        ui.row().p(12.0).children(|ui| {
            ui.text("Connecting to herdr bridge…")
                .text_sm()
                .text_color(theme.muted_foreground);
        });
        return;
    };
    let focused_workspace = snapshot.focused_workspace_id.clone();
    let tabs: Vec<&TabInfo> = snapshot
        .tabs
        .as_ref()
        .map(|t| {
            t.iter()
                .filter(|t| {
                    focused_workspace.is_none()
                        || t.workspace_id.as_deref() == focused_workspace.as_deref()
                })
                .collect()
        })
        .unwrap_or_default();
    ui.row()
        .w_fill()
        .h(36.0)
        .px(8.0)
        .gap(4.0)
        .items_center()
        .children(|ui| {
            for tab in tabs {
                let tab_id = tab.tab_id.clone().unwrap_or_default();
                if tab_id.is_empty() {
                    continue;
                }
                let label = tab
                    .label
                    .clone()
                    .or_else(|| number_label(tab.number.as_ref()))
                    .unwrap_or_else(|| "tab".into());
                let status = tab.agent_status.clone().unwrap_or_default();
                let focused = tab.focused.unwrap_or(false);
                if clickable_row(ui, focused, |ui| {
                    ui.text(label).text_sm();
                    if !status.is_empty() {
                        ui.text(format!("· {status}"))
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    }
                }) {
                    bridge.focus_tab(machine, &tab_id);
                }
            }
        });
}

/// Pane cells for the focused tab (or the whole workspace when no tab
/// is focused). Real layout geometry (`layouts[].panes[].rect`) lands
/// with the panegrid composition commit; cells here carry identity +
/// status and reserve the interior for terminal attach.
fn pane_grid(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    snapshot: Option<&SessionSnapshot>,
    host: &mut TerminalHost,
) {
    let theme = ui.theme();
    let Some(snapshot) = snapshot else { return };
    let focused_tab = snapshot.focused_tab_id.clone();
    let panes: Vec<&PaneInfo> = snapshot
        .panes
        .as_ref()
        .map(|p| {
            p.iter()
                .filter(|p| {
                    focused_tab.is_none()
                        || p.tab_id.as_deref() == focused_tab.as_deref()
                })
                .collect()
        })
        .unwrap_or_default();
    if panes.is_empty() {
        ui.row().p(24.0).children(|ui| {
            ui.text("No panes in this workspace")
                .text_sm()
                .text_color(theme.muted_foreground);
        });
        return;
    }
    ui.row()
        .w_fill()
        .h_fill()
        .flex_wrap()
        .gap(8.0)
        .p(12.0)
        .children(|ui| {
            for pane in panes {
                pane_cell(ui, bridge, machine, pane, host);
            }
        });
}

fn pane_cell(
    ui: &mut Ui<'_>,
    bridge: &BridgeHost,
    machine: &str,
    pane: &PaneInfo,
    host: &mut TerminalHost,
) {
    let theme = ui.theme();
    let pane_id = pane.pane_id.clone().unwrap_or_default();
    if pane_id.is_empty() {
        return;
    }
    let title = pane
        .title
        .clone()
        .or_else(|| pane.label.clone())
        .or_else(|| pane.terminal_title.clone())
        .unwrap_or_else(|| pane_id.chars().take(8).collect());
    let status = pane.agent_status.clone().unwrap_or_default();
    let focused = pane.focused.unwrap_or(false);
    let cwd = pane.cwd.clone().unwrap_or_default();

    let pane_key = TerminalHost::pane_key(machine, &pane_id);
    host.ensure(bridge, machine, &pane_id);
    let dead = host.is_dead(&pane_key);
    let dead_reason = host.dead_reason(&pane_key);

    let cell = ui
        .column()
        .w(320.0)
        .h(200.0)
        .rounded(8.0)
        .border(1.0, theme.border)
        .when(focused, |c| c.border(1.0, theme.accent));
    let (_, response) = cell.children_with_response(|ui| {
        ui.row()
            .w_fill()
            .px(8.0)
            .py(6.0)
            .gap(6.0)
            .items_center()
            .children(|ui| {
                ui.text(title.clone()).text_sm().font_medium();
                if !status.is_empty() {
                    ui.text(format!("· {status}"))
                        .text_sm()
                        .text_color(theme.muted_foreground);
                }
            });
        ui.column().w_fill().h(1.0).bg(theme.border);
        if dead {
            ui.column()
                .w_fill()
                .h_fill()
                .p(8.0)
                .gap(4.0)
                .children(|ui| {
                    if !cwd.is_empty() {
                        ui.text(cwd.clone())
                            .text_sm()
                            .text_color(theme.muted_foreground);
                    }
                    ui.text(format!(
                        "terminal closed{}",
                        dead_reason
                            .map(|r| format!(": {r}"))
                            .unwrap_or_default()
                    ))
                    .text_sm()
                    .text_color(theme.muted_foreground);
                });
        } else {
            // The live terminal surface — painted via `App::paint`
            // on the host-assigned custom tag.
            ui.column()
                .w_fill()
                .h_fill()
                .p(4.0)
                .children(|ui| {
                    let element = host.mount_element(ui, &pane_key);
                    if element.clicked() {
                        host.activate(bridge, machine, &pane_id);
                    }
                });
        }
    });
    if response.hovered() {
        ui.set_cursor(CursorIcon::Pointer);
    }
    if response.clicked() {
        // Cell chrome (header/border) clicks focus the pane too — the
        // custom element's own click already routed through `activate`.
        host.activate(bridge, machine, &pane_id);
    }
}

/* ------------------------------ right panel --------------------------- */

/// Docked right panel — the Electron `RightPanel` column: surface tabs
/// (activate/close per tab) over the active surface's content. Only
/// surfaces with a wired data path render real content; the rest show
/// an honest pending state until their `SurfaceDataHost` slice lands —
/// never fixture data.
fn right_panel(
    ui: &mut Ui<'_>,
    panel: &mut PanelState,
    bridge: &BridgeHost,
    machine: &str,
    scope: &str,
    dark: bool,
) {
    let state = panel.store.get(scope);
    if !state.is_open || state.surfaces.is_empty() {
        return;
    }
    panel.ensure_cx(dark);
    let theme = ui.theme();
    let active_id = state
        .active_surface_id
        .clone()
        .or_else(|| state.surfaces.first().map(|s| s.id().to_string()));
    let active = state
        .surfaces
        .iter()
        .find(|s| Some(s.id().to_string()) == active_id)
        .cloned();

    ui.column()
        .w(340.0)
        .h_fill()
        .bg(theme.surface)
        .children(|ui| {
            // Tab strip — one row per open surface: title activates,
            // × closes (the store's close_surface neighbor-activation
            // rule applies).
            ui.row()
                .w_fill()
                .h(36.0)
                .px(6.0)
                .gap(2.0)
                .items_center()
                .overflow_hidden()
                .children(|ui| {
                    for surface in &state.surfaces {
                        let sid = surface.id().to_string();
                        let is_active = active_id.as_deref() == Some(sid.as_str());
                        let title = if surface.kind() == "git" {
                            format!("{} · pane", surface.title())
                        } else {
                            surface.title().to_string()
                        };
                        if clickable_row(ui, is_active, |ui| {
                            ui.text(title).text_sm();
                        }) {
                            panel.store.activate_surface(scope, &sid);
                        }
                        // Close affordance — small × at the row's end.
                        let close = ui
                            .row()
                            .px(4.0)
                            .py(2.0)
                            .rounded(4.0)
                            .hover(|s| s.bg(theme.accent.alpha(0.12)));
                        let (_, close_resp) = close.children_with_response(|ui| {
                            ui.text("×").text_sm().text_color(theme.muted_foreground);
                        });
                        if close_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if close_resp.clicked() {
                            panel.store.close_surface(scope, &sid);
                        }
                    }
                });
            ui.column().w_fill().h(1.0).bg(theme.border);

            // Active surface content.
            ui.column().w_fill().h_fill().children(|ui| {
                match active.as_ref().map(|s| s.kind()) {
                    Some("machines") => machines_surface(ui, panel, bridge, machine),
                    Some(kind) => {
                        let title = active
                            .as_ref()
                            .map(|s| s.title())
                            .unwrap_or("Surface");
                        ui.column()
                            .w_fill()
                            .h_fill()
                            .p(16.0)
                            .gap(8.0)
                            .children(|ui| {
                                ui.text(title).text_sm().font_medium();
                                ui.text(format!(
                                    "{kind} surface — plugin data wiring \
                                     lands with the remaining #1006 slices."
                                ))
                                .text_sm()
                                .text_color(theme.muted_foreground);
                            });
                    }
                    None => {}
                }
            });
        });

    // Drain component click events — the machines surface's Refresh /
    // Probe actions arrive as `click:*` records.
    let events = std::mem::take(&mut panel.cx.events);
    for event in events {
        if event.starts_with("click:") {
            panel
                .data
                .machines_action(bridge, machine, &event, panel.now_ms());
        }
    }
}

/// `machines.surface` — ensure data, build live props, render the
/// ported fixture component through the panel's MountCx.
fn machines_surface(
    ui: &mut Ui<'_>,
    panel: &mut PanelState,
    bridge: &BridgeHost,
    machine: &str,
) {
    let now = panel.now_ms();
    panel.data.ensure_machines(bridge, machine, now);
    let props = panel.data.machines_props(machine);
    crate::components::machines_surface::render_fixture(
        ui,
        &props,
        &[],
        &mut panel.cx,
    );
}

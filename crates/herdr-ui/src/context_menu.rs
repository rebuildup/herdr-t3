//! Right-click context-menu model (issue #748) — the item lists the
//! TS `ContextMenu` usages build in `WorkspaceSidebar.tsx` (machine
//! group header), `WorkspaceRow.tsx` (workspace row) and
//! `TabStrip.tsx` (tab pill). Everything here is pure data so the menu
//! contents are unit-testable without a window; rendering and dispatch
//! live in `app_view.rs`.
//!
//! Honesty boundary: items map onto RPCs/flows the shell already
//! issues — `machine_connect`/`machine_disconnect` client frames,
//! `workspace.create`/`workspace.close`/`workspace.rename`,
//! `tab.focus`/`tab.move`/`tab.close`/`tab.rename`, selection changes
//! and the clipboard. No new RPC surface is introduced.

use crate::model::{ContentModel, MachineModel, TabRow, WorkspaceRow};

/// What activating a menu row does — resolved by
/// [`crate::app_view::AppView::run_context_action`] into the same
/// calls the palette/`on_click` paths make.
#[derive(Debug, Clone, PartialEq)]
pub enum ContextMenuAction {
    /// `machine_connect` client frame.
    MachineConnect { machine: String },
    /// `machine_disconnect` client frame.
    MachineDisconnect { machine: String },
    /// `workspace.create { focus: true }` + return to default route —
    /// `newWorkspaceOn(machine.id)` in WorkspaceSidebar.tsx.
    NewWorkspace { machine: String },
    /// Workspace row "Focus" — `selectWorkspace` + focus handoff.
    FocusWorkspace {
        machine: String,
        workspace_id: String,
    },
    /// Workspace row "Rename…" — opens the shared rename dialog
    /// (`RenameKind::Workspace` → `workspace.rename`).
    RenameWorkspace {
        machine: String,
        workspace_id: String,
        label: String,
    },
    /// Workspace row "Copy workspace ID" — clipboard write of the
    /// internal id (the TS comment: IDs stay out of the default UI;
    /// the context menu is where they can be inspected).
    CopyWorkspaceId { workspace_id: String },
    /// Workspace row "Close" (destructive) — the `requestClose` flow:
    /// confirm dialog when the setting is on and panes remain, else
    /// `workspace.close` directly.
    CloseWorkspace {
        machine: String,
        workspace_id: String,
        title: String,
        pane_count: usize,
    },
    /// Tab "Focus tab" — `tab.focus` + focus handoff (`requestFocusHandoff`).
    FocusTab { machine: String, tab_id: String },
    /// Tab "Rename…" — `RenameKind::Tab` → `tab.rename`.
    RenameTab {
        machine: String,
        tab_id: String,
        label: String,
    },
    /// Tab "Move left/right" — `tab.move { tab_id, insert_index }`
    /// with the TS pre-removal insertion index.
    TabMove {
        machine: String,
        tab_id: String,
        insert_index: i64,
    },
    /// Tab "Close tab" (destructive) — `tab.close { tab_id }`.
    CloseTab { machine: String, tab_id: String },
    /// Topbar ⋯ "Split right/down" — `pane.split { direction,
    /// target_pane_id, focus: true }` (WorkspaceHeader icon buttons
    /// and menu items share this dispatch).
    PaneSplit {
        machine: String,
        pane_id: String,
        direction: String,
    },
    /// Topbar ⋯ "Swap pane" — `pane.swap { pane_id, direction:
    /// "right" }` verbatim from WorkspaceHeader.tsx.
    PaneSwap { machine: String, pane_id: String },
    /// Topbar ⋯ "Focus next pane" — the reading-order successor is
    /// resolved when the menu is built (`nextPaneInReadingOrder`
    /// port), so the action carries the concrete target.
    PaneFocus { machine: String, pane_id: String },
    /// Topbar ⋯ "Close pane" — `pane.close { pane_id }`.
    PaneClose { machine: String, pane_id: String },
    /// Topbar ⋯ "Zoom"/"Unzoom" — `pane.zoom { pane_id }`.
    PaneZoom { machine: String, pane_id: String },
    /// Topbar ⋯ "Rename pane…" — `RenameKind::Pane` → `pane.rename`
    /// (the TS `setRename({ kind: "pane", … })` row).
    RenamePane {
        machine: String,
        pane_id: String,
        label: String,
    },
    /// Topbar ⋯ "Prompt agent…"/"Send text to pane…" —
    /// `PaneMessageDialog` for the focused pane.
    PaneMessage { pane_id: String },
    /// Topbar ⋯ "Details…" — `PaneDetailsDialog` for the focused
    /// pane.
    PaneDetails { pane_id: String },
    /// Topbar ⋯ right-panel surface rows — the `openPanelSurface`
    /// items of WorkspaceHeader.tsx; each GPUI dialog is the host's
    /// rendering of that surface.
    OpenPanel { surface: PanelSurface },
    /// Docked-panel "+" / "Open a surface" rows (issue #806) — opens
    /// the surface as a tab in the current workspace's panel scope.
    DockedSurface {
        surface: crate::right_panel::DockedSurface,
    },
    /// Docked-panel hide button — `setPanelOpen(scope, false)`; tabs
    /// are kept like upstream.
    HideRightPanel,
    /// Agents shelf row "Focus" — `AgentRow.tsx` `focusAgent`:
    /// `requestFocusHandoff` + `selectWorkspace` + `pane.focus`.
    FocusAgent {
        machine: String,
        workspace_id: Option<String>,
        pane_id: String,
    },
    /// Agents shelf row "Details…" — `PaneDetailsDialog` for the
    /// entry's pane on its own machine (the TS `agentDetails` state).
    AgentDetails { machine: String, pane_id: String },
    /// Agents shelf row organize mutations (issue #808) —
    /// `inboxOrganize` plugin calls; the projection refreshes from the
    /// plugin's own `list` afterwards.
    AgentOrganize {
        machine: String,
        pane_id: String,
        action: AgentOrganizeMenuAction,
        snooze_spec: Option<String>,
    },
    /// Agents shelf row "Copy pane ID".
    CopyPaneId { pane_id: String },
}

/// `AgentOrganizeAction` in AgentRow.tsx — the plugin-backed shelf
/// mutations (`settle`/`snooze`/`restore` argv shapes live in
/// `inbox::organize_args`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentOrganizeMenuAction {
    Settle,
    Snooze,
    Restore,
}

/// The `inboxReady`/`inboxReason` props pair — resolved live from the
/// app-wide inbox store when the menu opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxMenuGate {
    /// `status.kind === "ready"` — organize actions are live.
    Ready,
    /// Not ready — `Some(reason)` for an `unavailable` status;
    /// `None` covers `loading` and the `error` fallback (the TS
    /// `inboxReason ?? "error"` → "inbox unavailable" label).
    Unavailable(Option<crate::inbox::InboxUnavailableReason>),
}

/// The right-panel surfaces the WorkspaceHeader ⋯ menu opens —
/// `RightPanelSurface["kind"]` minus `machines` (the GPUI host has no
/// machines-management surface yet; the sidebar machine rows and
/// `MachineDialog` cover add/connect/remove today).
#[derive(Debug, Clone, PartialEq)]
pub enum PanelSurface {
    /// `panel-git` scoped to a pane (`git:<pane_id>`).
    Git { pane_id: Option<String> },
    /// `panel-scripts`.
    Scripts,
    /// `panel-worktrees`.
    Worktrees,
    /// `panel-projects`.
    Projects,
    /// `panel-checkpoints` (optionally pane-scoped upstream; the
    /// GPUI dialog is machine-scoped).
    Checkpoints { pane_id: Option<String> },
    /// `panel-automations`.
    Automations,
    /// `panel-conversations`.
    Conversations,
    /// `panel-usage`.
    Usage,
    /// `panel-artifacts`.
    Artifacts,
    /// `panel-handoffs`.
    Handoffs,
    /// `panel-controls`.
    Controls,
    /// `panel-textgen`.
    Textgen,
    /// `panel-secrets`.
    Secrets,
    /// `panel-mcp`.
    Mcp,
}

/// One rendered menu row. `separator` rows carry no action/label —
/// they exist so builders can express `ContextMenuSeparator`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenuItem {
    /// Stable id — doubles as the `contextmenu.item.<id>` debug selector.
    pub id: &'static str,
    pub label: String,
    pub destructive: bool,
    pub disabled: bool,
    pub separator: bool,
    pub action: Option<ContextMenuAction>,
}

fn item(id: &'static str, label: &str, action: ContextMenuAction) -> ContextMenuItem {
    ContextMenuItem {
        id,
        label: label.to_string(),
        destructive: false,
        disabled: false,
        separator: false,
        action: Some(action),
    }
}

fn destructive(id: &'static str, label: &str, action: ContextMenuAction) -> ContextMenuItem {
    ContextMenuItem {
        destructive: true,
        ..item(id, label, action)
    }
}

fn disabled(mut it: ContextMenuItem, d: bool) -> ContextMenuItem {
    it.disabled = d;
    it
}

/// A non-separator row whose action may be absent — the ⋯ menu lists
/// pane rows even when no focused pane resolves a target (the TS
/// `disabled={!focusedPane}` rows).
fn opt_item(
    id: &'static str,
    label: &str,
    action: Option<ContextMenuAction>,
    disabled: bool,
) -> ContextMenuItem {
    ContextMenuItem {
        id,
        label: label.to_string(),
        destructive: false,
        disabled,
        separator: false,
        action,
    }
}

fn separator() -> ContextMenuItem {
    ContextMenuItem {
        id: "",
        label: String::new(),
        destructive: false,
        disabled: false,
        separator: true,
        action: None,
    }
}

/* ------------------------------ machine ------------------------------- */

/// The connect/disconnect entry for a machine — the same
/// `machineConnectAction` decision the settings Machines row makes
/// (local cannot disconnect; online/connecting/reconnecting offers
/// Disconnect; disabled rows offer nothing; the rest Connect/Reconnect).
fn machine_connect_item(m: &MachineModel) -> Option<ContextMenuItem> {
    let machine = m.id.clone();
    if m.kind == "local" {
        return None;
    }
    if matches!(m.status.as_str(), "online" | "connecting" | "reconnecting") {
        Some(item(
            "machine.disconnect",
            "Disconnect",
            ContextMenuAction::MachineDisconnect { machine },
        ))
    } else if !m.enabled {
        None
    } else {
        let label = if m.status != "offline" {
            "Reconnect"
        } else {
            "Connect"
        };
        Some(item(
            "machine.connect",
            label,
            ContextMenuAction::MachineConnect { machine },
        ))
    }
}

/// Machine group-header menu — `WorkspaceSidebar.tsx` `MachineFolder`
/// context menu: connect state action, then "New workspace here".
pub fn machine_menu(m: &MachineModel) -> Vec<ContextMenuItem> {
    let mut items = Vec::new();
    if let Some(connect) = machine_connect_item(m) {
        items.push(connect);
    }
    items.push(item(
        "machine.new-workspace",
        "New workspace here",
        ContextMenuAction::NewWorkspace {
            machine: m.id.clone(),
        },
    ));
    items
}

/* ----------------------------- workspace ------------------------------ */

/// Workspace row menu — `WorkspaceRow.tsx`: Focus / Rename… /
/// New workspace here / Copy workspace ID / — / Close (destructive).
pub fn workspace_menu(row: &WorkspaceRow) -> Vec<ContextMenuItem> {
    let machine = row.machine.clone();
    let workspace_id = row.workspace_id.clone();
    vec![
        item(
            "ws.focus",
            "Focus",
            ContextMenuAction::FocusWorkspace {
                machine: machine.clone(),
                workspace_id: workspace_id.clone(),
            },
        ),
        item(
            "ws.rename",
            "Rename…",
            ContextMenuAction::RenameWorkspace {
                machine: machine.clone(),
                workspace_id: workspace_id.clone(),
                label: row.title.clone(),
            },
        ),
        item(
            "ws.new-workspace",
            "New workspace here",
            ContextMenuAction::NewWorkspace {
                machine: machine.clone(),
            },
        ),
        item(
            "ws.copy-id",
            "Copy workspace ID",
            ContextMenuAction::CopyWorkspaceId {
                workspace_id: workspace_id.clone(),
            },
        ),
        separator(),
        destructive(
            "ws.close",
            "Close",
            ContextMenuAction::CloseWorkspace {
                machine,
                workspace_id,
                title: row.title.clone(),
                pane_count: row.pane_count,
            },
        ),
    ]
}

/* -------------------------------- tab --------------------------------- */

/// Tab-strip pill menu — `TabStrip.tsx`: Focus tab (disabled on the
/// selected tab) / Rename… / Move left / Move right (edge-disabled,
/// TS `insert_index` arithmetic) / — / Close tab (destructive).
pub fn tab_menu(content: &ContentModel, tab: &TabRow, index: usize) -> Vec<ContextMenuItem> {
    let machine = content.machine.clone();
    let tab_id = tab.tab_id.clone();
    let last = index + 1 >= content.tabs.len();
    vec![
        disabled(
            item(
                "tab.focus",
                "Focus tab",
                ContextMenuAction::FocusTab {
                    machine: machine.clone(),
                    tab_id: tab_id.clone(),
                },
            ),
            tab.selected,
        ),
        item(
            "tab.rename",
            "Rename…",
            ContextMenuAction::RenameTab {
                machine: machine.clone(),
                tab_id: tab_id.clone(),
                label: tab.title.clone(),
            },
        ),
        disabled(
            item(
                "tab.move-left",
                "Move left",
                ContextMenuAction::TabMove {
                    machine: machine.clone(),
                    tab_id: tab_id.clone(),
                    insert_index: (index as i64) - 1,
                },
            ),
            index == 0,
        ),
        disabled(
            item(
                "tab.move-right",
                "Move right",
                ContextMenuAction::TabMove {
                    machine,
                    tab_id,
                    insert_index: index as i64 + 2,
                },
            ),
            last,
        ),
        separator(),
        destructive(
            "tab.close",
            "Close tab",
            ContextMenuAction::CloseTab {
                machine: content.machine.clone(),
                tab_id: tab.tab_id.clone(),
            },
        ),
    ]
}

/* -------------------------------- agent -------------------------------- */

/// Agents shelf row context menu — `AgentRow.tsx` `ContextMenuContent`:
/// Focus, Details…, the plugin-backed organize block (ADR-0011 §10 —
/// a disabled reason row when no usable inbox plugin, never a silent
/// local write), and Copy pane ID. The TS `Snooze` submenu flattens
/// to preset rows — the GPUI menu has no submenus.
pub fn agent_menu(
    machine: &str,
    workspace_id: Option<&str>,
    pane_id: &str,
    has_pane_info: bool,
    shelf: Option<&'static str>,
    inbox: InboxMenuGate,
) -> Vec<ContextMenuItem> {
    let mut items = vec![item(
        "agent.focus",
        "Focus",
        ContextMenuAction::FocusAgent {
            machine: machine.to_string(),
            workspace_id: workspace_id.map(str::to_string),
            pane_id: pane_id.to_string(),
        },
    )];
    if has_pane_info {
        items.push(item(
            "agent.details",
            "Details…",
            ContextMenuAction::AgentDetails {
                machine: machine.to_string(),
                pane_id: pane_id.to_string(),
            },
        ));
    }
    items.push(separator());
    match inbox {
        InboxMenuGate::Unavailable(reason) => {
            use crate::inbox::InboxUnavailableReason as R;
            let label = match reason {
                Some(R::NotInstalled) => "inbox plugin not installed",
                Some(R::Disabled) => "inbox plugin disabled",
                Some(R::Incompatible) => "inbox contract incompatible",
                Some(R::Unreachable) => "inbox host unreachable",
                _ => "inbox unavailable",
            };
            items.push(ContextMenuItem {
                id: "agent.organize.unavailable",
                label: label.to_string(),
                destructive: false,
                disabled: true,
                separator: false,
                action: None,
            });
        }
        InboxMenuGate::Ready => {
            let organize = |id: &'static str,
                            label: &str,
                            action: AgentOrganizeMenuAction,
                            spec: Option<&'static str>| ContextMenuItem {
                id,
                label: label.to_string(),
                destructive: false,
                disabled: false,
                separator: false,
                action: Some(ContextMenuAction::AgentOrganize {
                    machine: machine.to_string(),
                    pane_id: pane_id.to_string(),
                    action,
                    snooze_spec: spec.map(str::to_string),
                }),
            };
            if shelf.is_some() {
                items.push(organize(
                    "agent.organize.restore",
                    "Restore",
                    AgentOrganizeMenuAction::Restore,
                    None,
                ));
            }
            if shelf != Some("snoozed") {
                items.push(organize(
                    "agent.organize.settle",
                    "Settle",
                    AgentOrganizeMenuAction::Settle,
                    None,
                ));
            }
            if shelf != Some("settled") {
                for (id, label, spec) in [
                    ("agent.organize.snooze.1h", "Snooze 1 hour", "+1h"),
                    ("agent.organize.snooze.1d", "Snooze 1 day", "+1d"),
                    ("agent.organize.snooze.1w", "Snooze 1 week", "+7d"),
                ] {
                    items.push(organize(
                        id,
                        label,
                        AgentOrganizeMenuAction::Snooze,
                        Some(spec),
                    ));
                }
            }
        }
    }
    items.push(separator());
    items.push(item(
        "agent.copy_pane_id",
        "Copy pane ID",
        ContextMenuAction::CopyPaneId {
            pane_id: pane_id.to_string(),
        },
    ));
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MachineModel, StatusTone};

    fn machine(id: &str, kind: &str, status: &str, enabled: bool) -> MachineModel {
        MachineModel {
            id: id.to_string(),
            label: id.to_string(),
            kind: kind.to_string(),
            enabled,
            status: status.to_string(),
            tone: StatusTone::Neutral,
            has_snapshot: true,
            target: None,
            session: None,
            detail: None,
            version: None,
            error: None,
            is_local: kind == "local",
        }
    }

    fn ws_row(machine: &str, id: &str) -> WorkspaceRow {
        WorkspaceRow {
            machine: machine.to_string(),
            workspace_id: id.to_string(),
            title: format!("title-{id}"),
            branch: None,
            agent_status: None,
            focused: false,
            tab_count: 1,
            pane_count: 2,
            selected: false,
        }
    }

    fn tab(id: &str, selected: bool) -> TabRow {
        TabRow {
            tab_id: id.to_string(),
            title: format!("tab-{id}"),
            focused: selected,
            agent_status: None,
            pane_count: 1,
            selected,
        }
    }

    fn content(tabs: Vec<TabRow>) -> ContentModel {
        ContentModel {
            machine: "local".to_string(),
            workspace_id: Some("w1".to_string()),
            title: "w1".to_string(),
            tabs,
            active_tab_id: None,
            canvas: Vec::new(),
            zoomed: false,
            can_drag_panes: false,
            unavailable: Vec::new(),
        }
    }

    fn ids(items: &[ContextMenuItem]) -> Vec<&'static str> {
        items.iter().map(|i| i.id).collect()
    }

    #[test]
    fn machine_menu_local_has_only_new_workspace() {
        // `kind == "local"` cannot disconnect — the settings row's
        // `machineConnectAction` gate applies here too.
        let items = machine_menu(&machine("local", "local", "online", true));
        assert_eq!(ids(&items), vec!["machine.new-workspace"]);
    }

    #[test]
    fn machine_menu_offline_connect_and_online_disconnect() {
        let items = machine_menu(&machine("box", "ssh", "offline", true));
        assert_eq!(ids(&items), vec!["machine.connect", "machine.new-workspace"]);
        assert_eq!(items[0].label, "Connect");
        assert!(matches!(
            items[0].action,
            Some(ContextMenuAction::MachineConnect { .. })
        ));

        let items = machine_menu(&machine("box", "ssh", "online", true));
        assert_eq!(ids(&items), vec!["machine.disconnect", "machine.new-workspace"]);

        // Disabled machines offer no connect action (settings parity).
        let items = machine_menu(&machine("box", "ssh", "offline", false));
        assert_eq!(ids(&items), vec!["machine.new-workspace"]);
    }

    #[test]
    fn workspace_menu_matches_ts_order_and_destructive_close() {
        let items = workspace_menu(&ws_row("local", "w1"));
        assert_eq!(
            ids(&items),
            vec!["ws.focus", "ws.rename", "ws.new-workspace", "ws.copy-id", "", "ws.close"]
        );
        assert!(items[4].separator);
        assert!(items[5].destructive);
        assert!(matches!(
            items[5].action,
            Some(ContextMenuAction::CloseWorkspace { pane_count: 2, .. })
        ));
    }

    #[test]
    fn tab_menu_edge_and_selected_disablement() {
        let c = content(vec![tab("t1", true), tab("t2", false), tab("t3", false)]);

        // First tab: focus disabled (selected), move-left disabled.
        let items = tab_menu(&c, &c.tabs[0], 0);
        assert!(items[0].disabled, "selected tab: Focus tab disabled");
        assert!(items[2].disabled, "first tab: Move left disabled");
        assert!(!items[3].disabled, "first tab: Move right enabled");
        assert!(matches!(
            items[3].action,
            Some(ContextMenuAction::TabMove { insert_index: 2, .. })
        ));
        assert!(items[5].destructive);

        // Last tab: move-right disabled.
        let items = tab_menu(&c, &c.tabs[2], 2);
        assert!(items[3].disabled, "last tab: Move right disabled");
        assert!(!items[2].disabled, "last tab: Move left enabled");
        assert!(matches!(
            items[2].action,
            Some(ContextMenuAction::TabMove { insert_index: 1, .. })
        ));
    }

    fn pane(id: &str, focused: bool, frame: (f64, f64, f64, f64)) -> crate::model::CanvasPane {
        crate::model::CanvasPane {
            pane_id: id.to_string(),
            title: format!("pane-{id}"),
            focused,
            frame,
            emphasis: state_projections::PaneFrameEmphasis::None,
            terminal_state: crate::model::PaneTerminalState::AttachPending,
            terminal_id: None,
            closed: false,
            closed_reason: None,
            info: protocol_codec::PaneInfo {
                agent: Some("claude".to_string()),
                ..Default::default()
            },
        }
    }

    #[test]
    fn pane_menu_matches_workspaceheader_order() {
        let mut c = content(vec![tab("t1", true)]);
        c.canvas = vec![
            pane("p1", true, (0.0, 0.0, 0.5, 1.0)),
            pane("p2", false, (0.5, 0.0, 0.5, 1.0)),
        ];
        c.active_tab_id = Some("t1".to_string());
        let active = c.tabs.iter().find(|t| t.tab_id == "t1");
        let items = pane_menu(&c, active);
        assert_eq!(
            ids(&items),
            vec![
                "pane.split-right",
                "pane.split-down",
                "",
                "pane.swap",
                "pane.focus-next",
                "pane.close",
                "",
                "pane.zoom",
                "tab.rename",
                "pane.rename",
                "pane.message",
                "pane.details",
                "",
                "panel.git",
                "panel.scripts",
                "panel.worktrees",
                "panel.projects",
                "panel.checkpoints",
                "panel.automations",
                "panel.conversations",
                "panel.usage",
                "panel.artifacts",
                "panel.handoffs",
                "panel.controls",
                "panel.textgen",
                "panel.secrets",
                "panel.mcp",
                "tab.close",
            ]
        );
        // Two side-by-side panes: focus-next resolves the right-hand
        // successor; agent panes label the message row "Prompt agent…".
        assert!(matches!(
            items[4].action,
            Some(ContextMenuAction::PaneFocus { ref pane_id, .. }) if pane_id == "p2"
        ));
        assert_eq!(items[10].label, "Prompt agent…");
        assert!(matches!(
            items[13].action,
            Some(ContextMenuAction::OpenPanel {
                surface: PanelSurface::Git { .. }
            })
        ));
        // Close tab is a plain row here — the ⋯ menu has no destructive
        // styling upstream.
        assert!(!items[26].destructive);
    }

    #[test]
    fn pane_menu_disables_pane_rows_without_focus() {
        let mut c = content(vec![tab("t1", true)]);
        c.canvas = vec![pane("p1", false, (0.0, 0.0, 1.0, 1.0))];
        c.active_tab_id = Some("t1".to_string());
        let active = c.tabs.iter().find(|t| t.tab_id == "t1");
        let items = pane_menu(&c, active);
        for id in [
            "pane.split-right",
            "pane.split-down",
            "pane.swap",
            "pane.focus-next",
            "pane.close",
            "pane.zoom",
            "pane.rename",
            "pane.message",
            "pane.details",
            "panel.git",
        ] {
            let row = items.iter().find(|i| i.id == id).unwrap();
            assert!(row.disabled, "{id} should be disabled");
        }
        // Unfocused pane → "Send text to pane…" label.
        let msg = items.iter().find(|i| i.id == "pane.message").unwrap();
        assert_eq!(msg.label, "Send text to pane…");
    }
}

/* ------------------------------ topbar pane menu ------------------------ */

/// `nextPaneInReadingOrder` port — sort by layout rect (y, then x)
/// and advance circularly. `CanvasPane::frame` carries the same
/// fractional rect herdr's `PaneLayoutSnapshot` provides upstream.
fn next_pane_in_reading_order(
    panes: &[crate::model::CanvasPane],
    focused_pane_id: &str,
) -> Option<String> {
    if panes.len() < 2 {
        return None;
    }
    let mut ordered: Vec<&crate::model::CanvasPane> = panes.iter().collect();
    ordered.sort_by(|a, b| {
        a.frame
            .1
            .partial_cmp(&b.frame.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.frame
                    .0
                    .partial_cmp(&b.frame.0)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let index = ordered
        .iter()
        .position(|p| p.pane_id == focused_pane_id)?;
    Some(ordered[(index + 1) % ordered.len()].pane_id.clone())
}

/// WorkspaceHeader ⋯ overflow menu — the full item list of
/// `WorkspaceHeader.tsx` `DropdownMenuContent`: split right/down,
/// swap/focus-next/close pane, zoom, rename tab/pane, message,
/// details, the right-panel surface rows, then close tab. Surface
/// dialogs resolve through the same `open_*_dialog` entry points the
/// palette `Open*` commands use; the upstream `machines` surface has
/// no GPUI host yet and is omitted (see [`PanelSurface`]).
pub fn pane_menu(
    content: &crate::model::ContentModel,
    active_tab: Option<&crate::model::TabRow>,
) -> Vec<ContextMenuItem> {
    let machine = content.machine.clone();
    let focused = content.canvas.iter().find(|p| p.focused);
    let pane_id = focused.map(|p| p.pane_id.clone());
    let has_pane = pane_id.is_some();
    let pane_count = content.canvas.len();
    let zoomed = content.zoomed;
    let mut items = Vec::new();
    // Pane ops stay listed but disabled without a focused pane —
    // `disabled={!focusedPane}` on every pane row upstream. Actions
    // are `Option` because a row can be enabled-by-count yet lack a
    // resolvable target (e.g. focus-next with no focused pane).
    let pane_act = |make: &dyn Fn(String) -> ContextMenuAction| {
        pane_id.clone().map(|pid| make(pid))
    };
    items.push(opt_item(
        "pane.split-right",
        "Split right",
        pane_act(&|pid| ContextMenuAction::PaneSplit {
            machine: machine.clone(),
            pane_id: pid,
            direction: "right".to_string(),
        }),
        !has_pane,
    ));
    items.push(opt_item(
        "pane.split-down",
        "Split down",
        pane_act(&|pid| ContextMenuAction::PaneSplit {
            machine: machine.clone(),
            pane_id: pid,
            direction: "down".to_string(),
        }),
        !has_pane,
    ));
    items.push(separator());
    items.push(opt_item(
        "pane.swap",
        "Swap pane",
        pane_act(&|pid| ContextMenuAction::PaneSwap {
            machine: machine.clone(),
            pane_id: pid,
        }),
        !has_pane || pane_count < 2,
    ));
    let next = pane_id
        .as_deref()
        .and_then(|pid| next_pane_in_reading_order(&content.canvas, pid));
    let next_disabled = pane_count < 2 || next.is_none();
    items.push(opt_item(
        "pane.focus-next",
        "Focus next pane",
        next.map(|pid| ContextMenuAction::PaneFocus {
            machine: machine.clone(),
            pane_id: pid,
        }),
        next_disabled,
    ));
    items.push(opt_item(
        "pane.close",
        "Close pane",
        pane_act(&|pid| ContextMenuAction::PaneClose {
            machine: machine.clone(),
            pane_id: pid,
        }),
        !has_pane,
    ));
    items.push(separator());
    items.push(opt_item(
        "pane.zoom",
        if zoomed { "Unzoom" } else { "Zoom" },
        pane_act(&|pid| ContextMenuAction::PaneZoom {
            machine: machine.clone(),
            pane_id: pid,
        }),
        !has_pane,
    ));
    // Rename/message/details group — no separator after Zoom, per
    // the TS menu; all three are `disabled={!focusedPane}` upstream.
    if let Some(tab) = active_tab {
        items.push(opt_item(
            "tab.rename",
            "Rename tab",
            Some(ContextMenuAction::RenameTab {
                machine: machine.clone(),
                tab_id: tab.tab_id.clone(),
                label: tab.title.clone(),
            }),
            false,
        ));
    }
    items.push(opt_item(
        "pane.rename",
        "Rename pane",
        focused.map(|p| ContextMenuAction::RenamePane {
            machine: machine.clone(),
            pane_id: p.pane_id.clone(),
            label: p.title.clone(),
        }),
        !has_pane,
    ));
    items.push(opt_item(
        "pane.message",
        if focused.map(|p| p.info.agent.is_some()).unwrap_or(false) {
            "Prompt agent…"
        } else {
            "Send text to pane…"
        },
        focused.map(|p| ContextMenuAction::PaneMessage {
            pane_id: p.pane_id.clone(),
        }),
        !has_pane,
    ));
    items.push(opt_item(
        "pane.details",
        "Details…",
        focused.map(|p| ContextMenuAction::PaneDetails {
            pane_id: p.pane_id.clone(),
        }),
        !has_pane,
    ));
    items.push(separator());
    // Right-panel surface rows — `openPanelSurface` order.
    let surfaces: &[(&str, &str, PanelSurface)] = &[
        (
            "panel.git",
            "Source Control",
            PanelSurface::Git {
                pane_id: pane_id.clone(),
            },
        ),
        ("panel.scripts", "Project Scripts", PanelSurface::Scripts),
        ("panel.worktrees", "Worktrees", PanelSurface::Worktrees),
        ("panel.projects", "Projects", PanelSurface::Projects),
        (
            "panel.checkpoints",
            "Checkpoints",
            PanelSurface::Checkpoints { pane_id: None },
        ),
        ("panel.automations", "Automations", PanelSurface::Automations),
        (
            "panel.conversations",
            "Conversations",
            PanelSurface::Conversations,
        ),
        ("panel.usage", "Usage", PanelSurface::Usage),
        ("panel.artifacts", "Artifacts", PanelSurface::Artifacts),
        ("panel.handoffs", "Handoffs", PanelSurface::Handoffs),
        ("panel.controls", "Controls", PanelSurface::Controls),
        ("panel.textgen", "Text Generation", PanelSurface::Textgen),
        ("panel.secrets", "Secrets", PanelSurface::Secrets),
        ("panel.mcp", "MCP", PanelSurface::Mcp),
    ];
    for &(id, ref label, ref surface) in surfaces {
        // Source Control is the only pane-gated surface upstream.
        let gated = matches!(surface, PanelSurface::Git { .. });
        items.push(disabled(
            item(id, label, ContextMenuAction::OpenPanel {
                surface: surface.clone(),
            }),
            gated && !has_pane,
        ));
    }
    if let Some(tab) = active_tab {
        items.push(item(
            "tab.close",
            "Close tab",
            ContextMenuAction::CloseTab {
                machine: content.machine.clone(),
                tab_id: tab.tab_id.clone(),
            },
        ));
    }
    items
}

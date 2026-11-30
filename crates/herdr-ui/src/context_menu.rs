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

/// WorkspaceHeader ⋯ overflow menu — the pane-action section of
/// `WorkspaceHeader.tsx`: split right/down, swap, focus next, close
/// pane, zoom toggle, then close tab. The rename/message/details and
/// right-panel surface items land with their own surfaces; this is
/// the pane-operations core.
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
    if let Some(pid) = pane_id.clone() {
        let pid_r = pid.clone();
        let pid_d = pid.clone();
        items.push(disabled(
            item(
                "pane.split-right",
                "Split right",
                ContextMenuAction::PaneSplit {
                    machine: machine.clone(),
                    pane_id: pid_r,
                    direction: "right".to_string(),
                },
            ),
            !has_pane,
        ));
        items.push(disabled(
            item(
                "pane.split-down",
                "Split down",
                ContextMenuAction::PaneSplit {
                    machine: machine.clone(),
                    pane_id: pid_d,
                    direction: "down".to_string(),
                },
            ),
            !has_pane,
        ));
        items.push(separator());
        items.push(disabled(
            item(
                "pane.swap",
                "Swap pane",
                ContextMenuAction::PaneSwap {
                    machine: machine.clone(),
                    pane_id: pid.clone(),
                },
            ),
            pane_count < 2,
        ));
        if let Some(next) = next_pane_in_reading_order(&content.canvas, &pid) {
            items.push(item(
                "pane.focus-next",
                "Focus next pane",
                ContextMenuAction::PaneFocus {
                    machine: machine.clone(),
                    pane_id: next,
                },
            ));
        }
        items.push(disabled(
            item(
                "pane.close",
                "Close pane",
                ContextMenuAction::PaneClose {
                    machine: machine.clone(),
                    pane_id: pid.clone(),
                },
            ),
            !has_pane,
        ));
        items.push(separator());
        items.push(disabled(
            item(
                "pane.zoom",
                if zoomed { "Unzoom" } else { "Zoom" },
                ContextMenuAction::PaneZoom {
                    machine,
                    pane_id: pid,
                },
            ),
            !has_pane,
        ));
    }
    if let Some(tab) = active_tab {
        items.push(separator());
        items.push(destructive(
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

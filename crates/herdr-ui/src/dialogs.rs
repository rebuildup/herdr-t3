//! Dialog view-models (issue #657) — the `ui.dialogs` surface of
//! `docs/migration/contracts/ui-shell.md`.
//!
//! TS sources: `src/components/RenameDialog.tsx` (rename workspace /
//! tab / pane) and the inline confirm-close flow in
//! `src/shell/WorkspaceSidebar.tsx` (`requestClose`, gated by
//! Settings → General "Confirm before closing workspace", issue #85).
//!
//! Scope honesty: the remaining dialog suite (MachineDialog,
//! PaneDetailsDialog, PaneMessageDialog, PaneCopyDialog, git,
//! worktrees, theme-mode tiles) is triggered from surfaces the GPUI
//! host does not have yet (context menus, the right panel, pane
//! context cards). This module ports the *model* of the two dialogs
//! that map onto operations the shell already owns — `workspace.close`
//! and `*.rename` — plus the shared overlay chrome in `app_view.rs`.
//! The missing piece is only the invoker UI; the confirm/rename
//! behavior itself is complete and tested.

/// `RenameTarget` in `src/components/RenameDialog.tsx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameTarget {
    pub kind: RenameKind,
    /// workspace_id / tab_id / pane_id depending on `kind`.
    pub id: String,
    /// Current display label — seeds the input value.
    pub label: String,
}

/// `RenameTarget["kind"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenameKind {
    Workspace,
    Tab,
    Pane,
}

impl RenameKind {
    /// `METHOD` record — the herdr RPC each kind issues.
    pub fn rpc_method(self) -> &'static str {
        match self {
            RenameKind::Workspace => "workspace.rename",
            RenameKind::Tab => "tab.rename",
            RenameKind::Pane => "pane.rename",
        }
    }

    /// `PARAM_KEY` record — the params object key carrying the id.
    pub fn param_key(self) -> &'static str {
        match self {
            RenameKind::Workspace => "workspace_id",
            RenameKind::Tab => "tab_id",
            RenameKind::Pane => "pane_id",
        }
    }

    /// `target?.kind` as printed in the dialog title
    /// (`Rename {kind}`).
    pub fn noun(self) -> &'static str {
        match self {
            RenameKind::Workspace => "workspace",
            RenameKind::Tab => "tab",
            RenameKind::Pane => "pane",
        }
    }
}

/// The rename dialog's submit payload — `submit()` in RenameDialog.tsx:
/// trimmed label; empty closes without an RPC.
pub fn rename_submit(target: &RenameTarget, value: &str) -> Option<(String, serde_json::Value)> {
    let label = value.trim();
    if label.is_empty() {
        return None;
    }
    Some((
        target.kind.rpc_method().to_string(),
        serde_json::json!({ target.kind.param_key(): target.id, "label": label }),
    ))
}

/// The modal dialog the shell currently shows — the GPUI counterpart
/// of the mounted `*Dialog` components. Exactly one at a time; it
/// renders above every other overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum DialogState {
    /// Inline confirm from `WorkspaceSidebar.requestClose` — "Close
    /// workspace?" before `workspace.close` when the General setting
    /// is on and the workspace still has panes.
    ConfirmCloseWorkspace {
        machine: String,
        workspace_id: String,
        /// `workspaceTitle(...)` at request time — the confirm copy
        /// quotes it ("<title>" still has N panes…).
        title: String,
        pane_count: usize,
    },
    /// `RenameDialog` — `value` is the live input text (seeded with
    /// `target.label`, trimmed on submit).
    Rename {
        machine: String,
        target: RenameTarget,
        value: String,
    },
}

impl DialogState {
    /// Stable id fragment for selectors (`dialog.confirm`,
    /// `dialog.rename`).
    pub fn kind_id(&self) -> &'static str {
        match self {
            DialogState::ConfirmCloseWorkspace { .. } => "confirm",
            DialogState::Rename { .. } => "rename",
        }
    }
}

/// `requestClose` decision in WorkspaceSidebar.tsx (issue #85):
/// workspaces that still have panes ask first *only* when the
/// setting is on; empty workspaces (and the setting-off case) close
/// directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    /// Issue `workspace.close` immediately.
    Direct,
    /// Open the confirm dialog; close only on confirm.
    Ask,
}

pub fn close_decision(confirm_enabled: bool, pane_count: usize) -> CloseDecision {
    if confirm_enabled && pane_count > 0 {
        CloseDecision::Ask
    } else {
        CloseDecision::Direct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_maps_kind_to_rpc_and_param() {
        let cases = [
            (RenameKind::Workspace, "workspace.rename", "workspace_id"),
            (RenameKind::Tab, "tab.rename", "tab_id"),
            (RenameKind::Pane, "pane.rename", "pane_id"),
        ];
        for (kind, method, param) in cases {
            assert_eq!(kind.rpc_method(), method);
            assert_eq!(kind.param_key(), param);
            let target = RenameTarget {
                kind,
                id: "id-1".into(),
                label: "old".into(),
            };
            let (m, params) = rename_submit(&target, "  new name  ").unwrap();
            assert_eq!(m, method);
            assert_eq!(params[param], serde_json::json!("id-1"));
            assert_eq!(params["label"], serde_json::json!("new name"));
        }
    }

    #[test]
    fn rename_empty_label_closes_without_rpc() {
        let target = RenameTarget {
            kind: RenameKind::Tab,
            id: "t".into(),
            label: "x".into(),
        };
        assert!(rename_submit(&target, "   ").is_none());
    }

    #[test]
    fn close_decision_setting_and_panes() {
        assert_eq!(close_decision(true, 3), CloseDecision::Ask);
        assert_eq!(close_decision(true, 0), CloseDecision::Direct);
        assert_eq!(close_decision(false, 3), CloseDecision::Direct);
    }
}

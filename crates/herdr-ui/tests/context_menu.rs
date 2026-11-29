//! Headless interaction tests for the right-click context menus
//! (issue #748): real `TestAppContext` mouse-down/click dispatch
//! against `AppView` over fixture data — `simulate_mouse_down` with
//! `MouseButton::Right` is the DOM `contextmenu` analogue, and menu
//! rows are clicked like palette rows. Mutating dispatch is asserted
//! through `AppView::rpc_requests` / `AppView::client_frames` — the
//! fixture recording contract from issue #745.

use std::collections::HashMap;

use gpui::{Modifiers, MouseButton, Point, TestAppContext};
use herdr_ui::app_view::{AppView, FixtureData};
use protocol_codec::parse_session_snapshot;
use serde_json::json;

fn sel(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

/// Two machines so the sidebar renders group headers (`multi_machine`);
/// `box` is an offline ssh endpoint — its menu leads with Connect.
fn fixture() -> FixtureData {
    let snap_v = json!({
        "version": "22", "protocol": 22,
        "focused_workspace_id": "w1", "focused_tab_id": "w1:t1", "focused_pane_id": "w1:p1",
        "workspaces": [
            {"workspace_id": "w1", "label": "ui-a", "number": 1,
             "agent_status": "working", "focused": true,
             "pane_count": 2, "tab_count": 2, "active_tab_id": "w1:t1",
             "worktree": null},
            {"workspace_id": "w2", "label": "ui-b", "number": 2,
             "agent_status": "idle", "focused": false,
             "pane_count": 1, "tab_count": 1, "active_tab_id": "w2:t1",
             "worktree": null}
        ],
        "tabs": [
            {"tab_id": "w1:t1", "workspace_id": "w1", "label": "", "number": 1,
             "agent_status": "working", "focused": true, "pane_count": 1},
            {"tab_id": "w1:t2", "workspace_id": "w1", "label": "", "number": 2,
             "agent_status": null, "focused": false, "pane_count": 1},
            {"tab_id": "w2:t1", "workspace_id": "w2", "label": "", "number": 1,
             "agent_status": "idle", "focused": true, "pane_count": 1}
        ],
        "panes": [
            {"pane_id": "w1:p1", "tab_id": "w1:t1", "workspace_id": "w1",
             "agent_status": "working", "focused": true, "revision": 1,
             "terminal_id": "term-1", "title": "editor"},
            {"pane_id": "w1:p2", "tab_id": "w1:t2", "workspace_id": "w1",
             "agent_status": null, "focused": false, "revision": 1,
             "terminal_id": "term-3"},
            {"pane_id": "w2:p1", "tab_id": "w2:t1", "workspace_id": "w2",
             "agent_status": "idle", "focused": true, "revision": 1,
             "terminal_id": "term-2"}
        ],
        "agents": [],
        "layouts": []
    });
    let snap = parse_session_snapshot(&snap_v).unwrap();
    let mut snapshots = HashMap::new();
    snapshots.insert("local".to_string(), snap);
    let machines = vec![
        serde_json::from_value(json!({
            "id": "local", "label": "Local", "kind": "local",
            "enabled": true, "status": "online"
        }))
        .unwrap(),
        serde_json::from_value(json!({
            "id": "box", "label": "Box", "kind": "ssh",
            "enabled": true, "status": "offline"
        }))
        .unwrap(),
    ];
    let mut caps = HashMap::new();
    caps.insert("local".to_string(), Vec::<String>::new());
    FixtureData {
        machines,
        snapshots,
        capabilities: caps,
        machine_errors: HashMap::new(),
        closed_panes: HashMap::new(),
        persist_dir: None,
        plugin_requests: Vec::new(),
        rpc_requests: Vec::new(),
        client_frames: Vec::new(),
    }
}

fn redraw(vcx: &mut gpui::VisualTestContext) {
    let _ = vcx.cx.refresh();
    vcx.run_until_parked();
}

fn mount(cx: &mut TestAppContext) -> (gpui::Entity<AppView>, &mut gpui::VisualTestContext) {
    cx.add_window_view(|window, cx| AppView::with_model(window, cx, fixture()))
}

fn center_of(vcx: &mut gpui::VisualTestContext, selector: &str) -> Point<gpui::Pixels> {
    vcx.debug_bounds(sel(selector))
        .unwrap_or_else(|| panic!("missing debug bounds for {selector}"))
        .center()
}

/// The DOM `contextmenu` analogue — right mouse-down at the element's
/// center.
fn right_click_selector(vcx: &mut gpui::VisualTestContext, selector: &str) {
    let pos = center_of(vcx, selector);
    vcx.simulate_mouse_down(pos, MouseButton::Right, Modifiers::none());
    redraw(vcx);
}

fn click_selector(vcx: &mut gpui::VisualTestContext, selector: &str) {
    let pos = center_of(vcx, selector);
    vcx.simulate_click(pos, Modifiers::none());
    redraw(vcx);
}

#[test]
fn workspace_row_menu_opens_and_rename_dispatches() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    right_click_selector(vcx, "workspace.item.local:w2");

    view.read_with(&vcx.cx, |v, _| {
        assert!(v.context_menu_open());
        // `WorkspaceRow.tsx` order: Focus / Rename… / New workspace
        // here / Copy workspace ID / separator / Close.
        assert_eq!(
            v.context_menu_item_ids(),
            vec![
                "ws.focus",
                "ws.rename",
                "ws.new-workspace",
                "ws.copy-id",
                "",
                "ws.close"
            ]
        );
    });
    assert!(vcx.debug_bounds(sel("contextmenu.panel")).is_some());
    assert!(vcx.debug_bounds(sel("contextmenu.item.ws.close")).is_some());

    // "Rename…" opens the shared rename dialog for the workspace.
    click_selector(vcx, "contextmenu.item.ws.rename");
    view.read_with(&vcx.cx, |v, _| {
        assert!(!v.context_menu_open());
        assert_eq!(v.dialog_kind(), Some("rename"));
    });
}

#[test]
fn workspace_focus_item_selects_workspace() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // Content starts on the herdr-focused workspace w1.
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(
            v.shell_model()
                .content
                .as_ref()
                .unwrap()
                .workspace_id
                .as_deref(),
            Some("w1")
        );
    });

    right_click_selector(vcx, "workspace.item.local:w2");
    click_selector(vcx, "contextmenu.item.ws.focus");

    view.read_with(&vcx.cx, |v, _| {
        assert!(!v.context_menu_open());
        assert_eq!(
            v.shell_model()
                .content
                .as_ref()
                .unwrap()
                .workspace_id
                .as_deref(),
            Some("w2")
        );
        assert_eq!(v.shell_model().selected_workspace.as_deref(), Some("w2"));
    });
}

#[test]
fn tab_menu_edges_and_move_dispatch() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // w1 has two tabs; t1 is first+selected, t2 is last.
    right_click_selector(vcx, "tab.item.w1:t1");
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(
            v.context_menu_item_ids(),
            vec![
                "tab.focus",
                "tab.rename",
                "tab.move-left",
                "tab.move-right",
                "",
                "tab.close"
            ]
        );
    });

    // First tab: Focus tab + Move left disabled (TS guards), Move
    // right enabled with the pre-removal insert_index (index+2 = 2).
    // Disabled rows still render — assert via item model: the ids list
    // doesn't carry flags, so exercise the enabled one.
    click_selector(vcx, "contextmenu.item.tab.move-right");
    view.read_with(&vcx.cx, |v, _| {
        assert!(!v.context_menu_open());
        let frames = v.rpc_requests();
        assert!(
            frames.iter().any(|f| f["method"] == "tab.move"
                && f["params"]["tab_id"] == "w1:t1"
                && f["params"]["insert_index"] == 2),
            "expected tab.move rpc, got {frames:?}"
        );
    });

    // Last tab: Move right disabled — but "Close tab" still dispatches.
    right_click_selector(vcx, "tab.item.w1:t2");
    click_selector(vcx, "contextmenu.item.tab.close");
    view.read_with(&vcx.cx, |v, _| {
        let frames = v.rpc_requests();
        assert!(
            frames.iter().any(|f| f["method"] == "tab.close"
                && f["params"]["tab_id"] == "w1:t2"),
            "expected tab.close rpc, got {frames:?}"
        );
    });
}

#[test]
fn tab_menu_disabled_row_is_inert() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // "Focus tab" is disabled on the selected tab (TS `disabled={selected}`).
    // The ui-kit row suppresses activation: the menu stays open and no
    // `tab.focus` frame is recorded.
    right_click_selector(vcx, "tab.item.w1:t1");
    click_selector(vcx, "contextmenu.item.tab.focus");
    view.read_with(&vcx.cx, |v, _| {
        assert!(v.context_menu_open(), "disabled row must not activate");
        assert!(
            !v.rpc_requests()
                .iter()
                .any(|f| f["method"] == "tab.focus"),
            "disabled Focus tab must not dispatch"
        );
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
}

#[test]
fn machine_menu_connect_and_new_workspace() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // Offline ssh machine: Connect + New workspace here (local would
    // offer only the latter — it cannot disconnect).
    right_click_selector(vcx, "machine.item.box");
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(
            v.context_menu_item_ids(),
            vec!["machine.connect", "machine.new-workspace"]
        );
    });
    click_selector(vcx, "contextmenu.item.machine.connect");
    view.read_with(&vcx.cx, |v, _| {
        assert!(!v.context_menu_open());
        let frames = v.client_frames();
        assert!(
            frames.iter().any(|f| f["type"] == "machine_connect" && f["machine"] == "box"),
            "expected machine_connect frame, got {frames:?}"
        );
    });

    // Local machine header: no connect/disconnect item.
    right_click_selector(vcx, "machine.item.local");
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.context_menu_item_ids(), vec!["machine.new-workspace"]);
    });
    click_selector(vcx, "contextmenu.item.machine.new-workspace");
    view.read_with(&vcx.cx, |v, _| {
        let frames = v.rpc_requests();
        assert!(
            frames.iter().any(|f| f["method"] == "workspace.create"
                && f["machine"] == "local"
                && f["params"]["focus"] == true),
            "expected workspace.create rpc, got {frames:?}"
        );
    });
}

#[test]
fn menu_closes_on_escape_and_outside_press() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    right_click_selector(vcx, "workspace.item.local:w1");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert!(v.context_menu_open()));

    // Escape closes (menu owns focus — its key handler runs).
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert!(!v.context_menu_open()));

    // Outside press closes: right-click again, then left-click the
    // canvas center (outside the panel bounds).
    right_click_selector(vcx, "workspace.item.local:w1");
    view.read_with(&vcx.cx, |v, _| assert!(v.context_menu_open()));
    let canvas = center_of(vcx, "shell.canvas");
    vcx.simulate_click(canvas, Modifiers::none());
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert!(!v.context_menu_open()));
}

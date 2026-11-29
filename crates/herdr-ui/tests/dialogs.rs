//! Headless dialog-suite tests (issue #667): the GPUI port of the
//! TS dialog set — machine add/rename/remove, pane details/message/
//! copy, worktrees and the git changes dialog — plus the B7 UI-state
//! persistence hook. Same `TestAppContext` fixture pattern as
//! `tests/surfaces.rs`.
//!
//! The fixture `DataSource` has no bridge, so every RPC issued by a
//! dialog stays in flight — the tests assert open/close transitions,
//! selector-addressable chrome, key handling (Esc/Enter/Tab) and the
//! honest pending/empty states, never fabricated results.

use std::collections::HashMap;

use gpui::{Modifiers, Point, TestAppContext};
use herdr_ui::app_view::{AppView, FixtureData};
use herdr_ui::dialogs::MachineDialogMode;
use protocol_codec::parse_session_snapshot;
use serde_json::json;

fn sel(name: &str) -> &'static str {
    Box::leak(name.to_string().into_boxed_str())
}

fn palette_chord() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    }
}

fn fixture() -> FixtureData {
    let snap_v = json!({
        "version": "22", "protocol": 22,
        "focused_workspace_id": "w1", "focused_tab_id": "w1:t1", "focused_pane_id": "w1:p1",
        "workspaces": [
            {"workspace_id": "w1", "label": "ui-a", "number": 1,
             "agent_status": "working", "focused": true,
             "pane_count": 1, "tab_count": 1, "active_tab_id": "w1:t1",
             "worktree": null},
            {"workspace_id": "w2", "label": "ui-b", "number": 2,
             "agent_status": "idle", "focused": false,
             "pane_count": 1, "tab_count": 1, "active_tab_id": "w2:t1",
             "worktree": null}
        ],
        "tabs": [
            {"tab_id": "w1:t1", "workspace_id": "w1", "label": "", "number": 1,
             "agent_status": "working", "focused": true, "pane_count": 1},
            {"tab_id": "w2:t1", "workspace_id": "w2", "label": "", "number": 1,
             "agent_status": "idle", "focused": true, "pane_count": 1}
        ],
        "panes": [
            {"pane_id": "w1:p1", "tab_id": "w1:t1", "workspace_id": "w1",
             "agent_status": "working", "focused": true, "revision": 1,
             "terminal_id": "term-1", "title": "editor"},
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
    let mut machines = Vec::new();
    machines.push(
        serde_json::from_value(json!({
            "id": "local", "label": "Local", "kind": "local",
            "enabled": true, "status": "online"
        }))
        .unwrap(),
    );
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
    }
}

fn redraw(vcx: &mut gpui::VisualTestContext) {
    let _ = vcx.cx.refresh();
    vcx.run_until_parked();
}

fn mount(cx: &mut TestAppContext) -> (gpui::Entity<AppView>, &mut gpui::VisualTestContext) {
    cx.add_window_view(|window, cx| AppView::with_model(window, cx, fixture()))
}

fn click_selector(vcx: &mut gpui::VisualTestContext, selector: &str) {
    let bounds = vcx
        .debug_bounds(sel(selector))
        .unwrap_or_else(|| panic!("missing debug bounds for {selector}"));
    let center = bounds.center();
    vcx.simulate_click(
        Point {
            x: center.x,
            y: center.y,
        },
        Modifiers::none(),
    );
    vcx.run_until_parked();
}

/// Clone the focused canvas pane out of the shell model — the same
/// `&CanvasPane` the palette rows hand to the dialog openers.
fn focused_pane(view: &AppView) -> herdr_ui::model::CanvasPane {
    view.shell_model()
        .content
        .as_ref()
        .expect("content model")
        .canvas
        .iter()
        .find(|p| p.focused)
        .or_else(|| view.shell_model().content.as_ref().unwrap().canvas.first())
        .expect("a canvas pane")
        .clone()
}

/* ------------------------------ machine ------------------------------- */

#[test]
fn machine_add_dialog_opens_edits_and_cancels() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    vcx.update(|window, app| {
        view.update(app, |v, _cx| {
            v.open_machine_dialog(MachineDialogMode::Add, None, window);
        });
    });
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("machine"));
    });
    assert!(vcx.debug_bounds(sel("dialog.machine.panel")).is_some());
    assert!(vcx.debug_bounds(sel("dialog.machine.submit")).is_some());

    // Type into the label field, Tab to the target field, Escape
    // cancels (not busy).
    vcx.simulate_input("work-laptop");
    redraw(vcx);
    vcx.simulate_keystrokes("tab");
    redraw(vcx);
    vcx.simulate_input("me@host");
    redraw(vcx);
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert_eq!(v.dialog_kind(), None));
}

#[test]
fn machine_remove_dialog_confirms_close() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // Remove mode needs a MachineModel — borrow one from the sidebar.
    let machine = view.read_with(&vcx.cx, |v, _| {
        v.shell_model()
            .sidebar
            .first()
            .map(|g| g.machine.clone())
    });
    let Some(machine) = machine else {
        // Sidebar group shape may differ — fall back to a direct open
        // with no seed (remove still renders its confirm copy).
        vcx.update(|window, app| {
            view.update(app, |v, _cx| {
                v.open_machine_dialog(MachineDialogMode::Remove, None, window);
            });
        });
        redraw(vcx);
        view.read_with(&vcx.cx, |v, _| {
            assert_eq!(v.dialog_kind(), Some("machine"));
        });
        vcx.simulate_keystrokes("escape");
        redraw(vcx);
        view.read_with(&vcx.cx, |v, _| assert_eq!(v.dialog_kind(), None));
        return;
    };
    vcx.update(|window, app| {
        view.update(app, |v, _cx| {
            v.open_machine_dialog(MachineDialogMode::Remove, Some(&machine), window);
        });
    });
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("machine"));
    });
    // Remove has no fields — Enter submits immediately; with the
    // fixture (no bridge) the frame goes nowhere and the dialog stays
    // busy, so Escape is blocked (`close_blocked`).
    vcx.simulate_keystrokes("enter");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("machine"));
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("machine"));
    });
}

/* --------------------------- pane dialogs ---------------------------- */

#[test]
fn pane_details_message_copy_open_and_cancel() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    for (kind, selector) in [
        ("pane-details", "dialog.pane-details.panel"),
        ("pane-message", "dialog.pane-message.panel"),
        ("pane-copy", "dialog.pane-copy.panel"),
        ("git", "dialog.git.panel"),
    ] {
        let pane = view.read_with(&vcx.cx, |v, _| focused_pane(v));
        vcx.update(|window, app| {
            view.update(app, |v, _cx| match kind {
                "pane-details" => v.open_pane_details(&pane, window),
                "pane-message" => v.open_pane_message(&pane, window),
                "pane-copy" => v.open_pane_copy(&pane, window),
                _ => v.open_git_dialog(&pane, window),
            });
        });
        redraw(vcx);
        view.read_with(&vcx.cx, |v, _| {
            assert_eq!(v.dialog_kind(), Some(kind), "dialog {kind} did not open");
        });
        assert!(
            vcx.debug_bounds(sel(selector)).is_some(),
            "missing panel bounds for {selector}"
        );
        // Every variant closes on Escape (none are busy-blocked).
        vcx.simulate_keystrokes("escape");
        redraw(vcx);
        view.read_with(&vcx.cx, |v, _| assert_eq!(v.dialog_kind(), None));
    }
}

#[test]
fn pane_copy_offers_scrollback_candidates_from_mounted_surface() {
    // Issue #686: the copy dialog's scrollback candidates come from the
    // mounted TerminalSurface's kept history — `text_of` over the
    // engine, the `readScrollback` port. With a live surface the
    // "Terminal scrollback"/"Visible screen" rows must appear even
    // though the fixture bridge never resolves the transcript pages.
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    let entity = view.read_with(&vcx.cx, |v, _| {
        v.terminal_entity("local", "w1:p1").expect("mounted terminal")
    });
    entity.read_with(&vcx.cx, |tv, _| {
        tv.surface()
            .borrow_mut()
            .write(b"\x1b[2J\x1b[Hscrollback line one\r\nscrollback line two\r\nscrollback line three")
            .expect("attach write");
    });

    let pane = view.read_with(&vcx.cx, |v, _| focused_pane(v));
    vcx.update(|window, app| {
        view.update(app, |v, _cx| v.open_pane_copy(&pane, window));
    });
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("pane-copy"));
    });
    assert!(
        vcx.debug_bounds(sel("dialog.pane-copy.candidate.scrollback-all")).is_some(),
        "scrollback-all candidate missing — TerminalSurface history was not read"
    );
    assert!(vcx.debug_bounds(sel("dialog.pane-copy.candidate.scrollback-viewport")).is_some());
}

#[test]
fn pane_message_plain_enter_inserts_newline() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    let pane = view.read_with(&vcx.cx, |v, _| focused_pane(v));
    vcx.update(|window, app| {
        view.update(app, |v, _cx| v.open_pane_message(&pane, window));
    });
    redraw(vcx);
    vcx.simulate_input("line one");
    redraw(vcx);
    // Plain Enter is a newline in the multiline composer — the dialog
    // must stay open (⌘/Ctrl+Enter submits).
    vcx.simulate_keystrokes("enter");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("pane-message"));
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert_eq!(v.dialog_kind(), None));
}

/* ---------------------------- worktrees ------------------------------ */

#[test]
fn worktrees_dialog_opens_and_closes() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    vcx.update(|window, app| {
        view.update(app, |v, _cx| v.open_worktrees_dialog(window));
    });
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("worktrees"));
    });
    assert!(vcx.debug_bounds(sel("dialog.worktrees.panel")).is_some());
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| assert_eq!(v.dialog_kind(), None));
}

/* ------------------------- palette integration ------------------------ */

#[test]
fn palette_pane_rows_open_dialogs() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = mount(&mut cx);
    redraw(vcx);

    // "Pane details" row — gated on the focused pane like the TS
    // context menu.
    vcx.simulate_keystrokes(palette_chord());
    redraw(vcx);
    vcx.simulate_input("pane details");
    redraw(vcx);
    vcx.simulate_keystrokes("enter");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("pane-details"));
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);

    // "Copy output" row.
    vcx.simulate_keystrokes(palette_chord());
    redraw(vcx);
    vcx.simulate_input("copy output");
    redraw(vcx);
    vcx.simulate_keystrokes("enter");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("pane-copy"));
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);

    // "Worktrees" row.
    vcx.simulate_keystrokes(palette_chord());
    redraw(vcx);
    vcx.simulate_input("worktrees");
    redraw(vcx);
    vcx.simulate_keystrokes("enter");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert_eq!(v.dialog_kind(), Some("worktrees"));
    });
    vcx.simulate_keystrokes("escape");
    redraw(vcx);
}

/* --------------------------- persistence (B7) ------------------------- */

#[test]
fn settings_toggle_persists_ui_state() {
    // Hermetic persistence: `FixtureData::persist_dir` is the explicit
    // opt-in — the fixture path never touches the platform config dir.
    let dir = std::env::temp_dir().join(format!("herdr-ui-667-{}", std::process::id()));
    let mut data = fixture();
    data.persist_dir = Some(dir.clone());
    let mut cx = TestAppContext::single();
    let (view, vcx) =
        cx.add_window_view(|window, cx| AppView::with_model(window, cx, data));
    redraw(vcx);

    // Flip copy-on-select through the real settings UI — every
    // settings mutation funnels through `persist_save`.
    vcx.simulate_keystrokes(palette_chord());
    redraw(vcx);
    click_selector(vcx, "palette.action.settings");
    redraw(vcx);
    click_selector(vcx, "settings.nav.terminal");
    redraw(vcx);
    click_selector(vcx, "settings.toggle.settings.copy-on-select");
    redraw(vcx);
    view.read_with(&vcx.cx, |v, _| {
        assert!(v.settings().terminal.copy_on_select);
    });

    let path = dir.join("ui-state.json");
    assert!(path.exists(), "ui-state.json was not written");
    let text = std::fs::read_to_string(&path).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        parsed["herdr-t3:appearance"],
        serde_json::Value::String("system".into())
    );
    assert_eq!(
        parsed["herdr-t3:settings:terminal"]["copyOnSelect"],
        serde_json::Value::Bool(true)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

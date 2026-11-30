# GPUI state-matched captures — #809 leg 2

Program #801. Second capture leg: the real `herdr-ui` window driven
through arbitrary states via the `HOXAY_UI_RPC` JSON-lines transport
(`crates/herdr-ui/src/ui_rpc.rs`), captured by
`scripts/capture-gpui-states.ts`. This removes the leg-1 blocker
("GPUI state transport — fixture-initial only").

## Method

- Same isolated session fixture as `capture-gpui.sh` /
  `capture-evidence.ts` (two workspaces, scrollback-rich panes,
  `ht3gpui` session).
- `HOXAY_UI_RPC=1` enables a stdin JSON-lines channel; every verb
  dispatches through `WindowHandle::update` on the UI thread — the
  same handlers user input reaches (`select_workspace`,
  `toggle_palette`, `open_settings_section`, `bridge_rpc` pane ops,
  `set_appearance` + `persist_save`, `open_*_context_menu`,
  `right_panel.open_surface`/`set_open`).
- Context menus have no pointer in the transport, so
  `contextmenu.open {kind}` picks the real open handler and anchors
  the popover at a fixed point inside that surface's region — menu
  contents are identical to a right-click; only the position is
  approximated.
- Each state: act/observe steps → settle → `screencapture` of the
  1440x900 window at 40,40 → `NN-name.png` + `manifest.json` (every
  RPC reply recorded; gitignored PNGs, committed manifest).

## Coverage (23 captured states)

shell-default, workspace select (b→a), sidebar collapse/restore,
command palette open/close, goto picker open/close, settings
general/appearance open + close, pane split-right, pane zoom
on/off, theme light/dark/system, context menus
(workspace/pane/closed), right panel plugins open/closed.

Identical-md5 groups are the honest return-to-baseline states:

- `03==05==07==09==12` — workspace/sidebar/palette/goto/settings
  close all resolve to the same dark shell frame.
- `13==15==17==18==21` — split-right is the post-split baseline;
  unzoom, dark theme, system theme (resolves dark here) and
  context-menu close all land on it.

`23-right-panel-closed` differs from `21` only in terminal
selection-wash pixels (`terminal_selection_background`): a stored
per-pane selection repaints at a different anchor after the panel
focus round-trip. The panel column itself is fully closed (no
layout-region diff) and `state.panel_open` observed `false` —
recorded as a transient paint artifact, not a panel-state defect.

## Recorded skips (transport gaps — never faked)

- `notices-toast` — no notice-injection verb yet
- `narrow-viewport` — no window-resize verb yet

## Pairing

Electron legs for the same states come from
`scripts/capture-evidence.ts` (headless Chrome CDP); diff/visual
review per `docs/design/verification.md` Pass A/B is the #809
triage step that consumes these PNGs.

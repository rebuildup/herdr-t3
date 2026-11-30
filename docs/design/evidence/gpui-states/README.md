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
  `set_appearance` + `persist_save`).
- Each state: act/observe steps → settle → `screencapture` of the
  1440x900 window at 40,40 → `NN-name.png` + `manifest.json` (every
  RPC reply recorded; gitignored PNGs, committed manifest).

## Coverage (18 captured states)

shell-default, workspace select (b→a), sidebar collapse/restore,
command palette open/close, goto picker open/close, settings
general/appearance open + close, pane split-right, pane zoom
on/off, theme light/dark/system.

Identical-md5 pairs are the honest return-to-baseline states
(03==05==07==09==12 all resolve to the shell-default frame).

## Recorded skips (transport gaps — never faked)

- `context-menu-*` — no pointer-anchored contextmenu verb yet
- `notices-toast` — no notice-injection verb yet
- `right-panel` — no `panel.open` verb yet
- `narrow-viewport` — no window-resize verb yet

## Pairing

Electron legs for the same states come from
`scripts/capture-evidence.ts` (headless Chrome CDP); diff/visual
review per `docs/design/verification.md` Pass A/B is the #809
triage step that consumes these PNGs.

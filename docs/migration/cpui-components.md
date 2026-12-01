# CPUI component mapping ledger (issue #913, program #908)

Maps each `src/` component exercised by the seed story manifests to its
CPUI implementation in `crates/ui-cpui/`, and records the known diffs.
This is the CPUI-side counterpart of `port-ledger.json` (which is
GPUI-shaped); once the evaluator ticket (#914) lands, diff entries here
feed the multi-axis comparison. **This ticket requires mapping + diff
recording, not parity** — parity is judged by the evaluator.

Reproduce: `cargo run -p ui-cpui --bin ui-story-runner` from the repo
root renders every manifest × case × theme headlessly
(`Offscreen` + `Context`, cpui `=0.1.2`) and writes
`harness/story/evidence/cpui/<story>__<case>__<theme>.{json,png}` in
the same `herdr-t3/story-evidence` v1 schema as the Web runner
(`harness/story/run-web.ts`, `adapter: "web"` vs `"cpui"`).

## Component map

| `src/` source | Manifest id | CPUI impl | Notes |
|---|---|---|---|
| `src/components/ui/button.tsx` | `ui.button` | `crates/ui-cpui/src/components/button.rs` | variants `default/secondary/outline/ghost/destructive`; sizes `xs/sm/default/lg/xl`; disabled state; `role=button` + label from children text |
| `src/components/ui/alert.tsx` | `ui.alert` | `crates/ui-cpui/src/components/alert.rs` | variants `default/error/info/success/warning`; `role=alert`; title/description/action slots |
| `src/components/ui/spinner.tsx` | `ui.spinner` | `crates/ui-cpui/src/components/spinner.rs` | sizes `xs/sm/md/lg`; tones `current/muted`; `role=status`, `aria-label="Loading"`; rotation approximated by elapsed-time arc, not a CSS keyframe |
| `src/components/surfaceLayout.tsx` | `surface.loading-rows` | `crates/ui-cpui/src/components/surface.rs` | `SurfaceLoadingRows`/`SurfaceSkeletonRows`/`SurfaceGroup`/`SurfaceRow`; `role=status` + `aria-label` parity; skeleton pulse gated on `theme.motion` |
| `src/components/ui/input.tsx` | `ui.input` | `crates/ui-cpui/src/components/input.rs` | sizes `sm/default/lg`; states `default/disabled`; `role=textbox` surrogate; `render_as` shared with `AutocompleteInput` |
| `src/components/ui/dialog.tsx` | `ui.dialog` | `crates/ui-cpui/src/components/dialog.rs` | `Dialog`/`Popup`/`Header`/`Footer`/`Title`/`Description`/`Panel`/`Action`/`Close`; `role=dialog` + `role=heading`; backdrop + centered panel via `ui.overlay(Place::Fill)` |
| `src/components/ui/popover.tsx` | `ui.popover` | `crates/ui-cpui/src/components/popover.rs` | `PopoverPopup` width `sm/md/lg/auto`, padding `default/compact/none`; `role=dialog` labelled by `PopoverTitle`; unanchored portal parks at window origin |
| `src/components/ui/tooltip.tsx` | `ui.tooltip` | `crates/ui-cpui/src/components/tooltip.rs` | `TooltipPopup` variants `default/glass/code`; `px-2 py-1 text-xs`; no ARIA role on either leg (axes stay UNVERIFIED); popups park at origin like the Web portal fallback |
| `src/components/ui/sheet.tsx` | `ui.sheet` | `crates/ui-cpui/src/components/sheet.rs` | `side` variants; `variant="inset"` floating panel; `role=dialog` labelled by sheet/dialog title; hairline borders approximated with 1px divs (no per-side border API) |
| `src/components/ui/menu.tsx` + `context-menu.tsx` | `ui.menu`, `ui.context-menu` | `crates/ui-cpui/src/components/menu.rs` | items/shortcut/detail/group-label/separator/checkbox/radio/sub-trigger; `role=menu/menuitem/menuitemcheckbox/menuitemradio/group`; checkbox indicator is a hand-drawn svg on Web → counted in the `svg` asset bucket (`MountCx.assets_svg`), lucide-equivalent glyphs stay in `icon` |
| `src/components/ui/select.tsx` | `ui.select` | `crates/ui-cpui/src/components/select.rs` | `role=combobox` trigger (auto width) + hidden `role=textbox` surrogate + `role=listbox`/`option` content; `selected` is a manifest prop — Web derives it from root `value`, the static CPUI mount cannot |
| `src/components/ui/autocomplete.tsx` | `ui.autocomplete` | `crates/ui-cpui/src/components/autocomplete.rs` | input delegates to the `input` port with `role=combobox`; popup width approximates `--anchor-width` with `MountCx.content_width` (viewport − root padding); Base UI internal "Dismiss" focus buttons emitted as 1×1 surrogates |
| `src/components/ui/command.tsx` | `ui.command` | `crates/ui-cpui/src/components/command.rs` | `CommandDialog` centered panel via `Place::Fill`; `CommandInput`/`List`/`Group`/`Item` reuse menu item metrics; `role=dialog/listbox/group/option` |

Shared infrastructure: `crates/ui-cpui/src/{tokens,mount,observe,story_app,components/overlay}.rs`
— `tokens.rs` ports the `src/index.css` token set (light/dark), `mount.rs`
renders manifest nodes to CPUI elements, `observe.rs` reads the AccessKit
tree into the same observed-state shape the Web runner produces,
`story_app.rs` hosts the App/frame loop.

## Known diffs (open, for #914 evaluation)

- **Spinner motion**: Web uses `animate-spin` (continuous CSS rotation);
  CPUI port redraws an arc from `ui.elapsed()` each frame — same visual
  intent, different mechanism; frame-exact rotation phase is not
  asserted by any manifest today.
- **Skeleton pulse**: Web `animate-pulse` via Tailwind; CPUI approximates
  with `theme.motion`-gated alpha oscillation.
- **Typography**: CPUI text renders in the platform generic sans-serif
  (Helvetica on macOS), not the Web `-apple-system` → SF Pro chain.
  Verified root cause (#936, `port-ledger.json` →
  `theme-tokens.font-metrics`): the system SF Pro file
  (`/System/Library/Fonts/SFNS.ttf`) is a variable font that
  cpui-render 0.1.2 fails to load and silently falls back — pinning it
  via `Offscreen::with_fonts`/`FontSpec::Path` produces bounds
  pixel-identical to the Helvetica default. Text bounds therefore run
  ~4-8% narrow; this is the recorded cause of the geometry-axis FAILs
  and the `ui.alert__variants__dark` pixel FAIL (alert height 60 vs
  68 px shifts every border pixel; mean_abs_diff is only 1.25).
- **Hover/focus rings**: `ring` styling approximated; `:focus-visible`
  semantics have no DOM equivalent — CPUI `focused` state is used.
- **Sub-pixel geometry**: CPUI layout is not Tailwind's flex/grid;
  padding/gap map through `tokens.rs` (`gap-*` → spacing scale) but
  intrinsic sizing (text width, borders) differs. No geometry expects
  exist in seed manifests yet.
- **Alert `controlAlignment`/`surface` props**: accepted but layout
  details simplified; not exercised by seed cases.
- **Overlay positioning**: Web popups are Base UI portals anchored to a
  trigger with collision avoidance, transforms and `dropdown-glass`
  surfaces. The static mount has no trigger, so dialogs/command render
  centered via `ui.overlay(Place::Fill)`, sheets fill an edge, and
  popover/menu/tooltip/select/autocomplete popups park at the window
  origin (or the measured story coordinates the unanchored Web
  fallback lands on). `dropdown-glass` is approximated by the solid
  `--popover` surface + border; backdrop is a flat `background/80`
  equivalent — no real backdrop-filter blur.
- **Anchor-derived sizing**: `min-w-(--anchor-width)` / `w-(--anchor-width)`
  have no trigger to measure; `MountCx.content_width` (viewport minus
  the 24px story-root padding) stands in for full-width anchors.
- **Base UI internals**: visually-hidden form inputs, focus "Dismiss"
  buttons and `keepMounted` indicators are emitted as 1×1 AccessKit
  surrogates so Structure/Semantic observe the same node multiset.
- **Menu switch variant**: `MenuCheckboxItem variant="switch"` renders
  the track approximation; the `icon` indicator-column variant shares
  the default 16px column metrics.
- **Coverage**: the overlay/form primitives and `ui.input` are ported
  (14 manifest ids). Remaining `src/components/ui` exports and all
  surfaces/application layers are #935+.

## Fault-injection parity

`--inject-fault drop-first-role-node` mirrors the Web runner: the first
manifest component node matching the case's first `role` expectation is
skipped during mount, and the run must FAIL. Verified:
`ui.button`, `ui.spinner` cases FAIL as required; `ui.alert` (no role
expect in its seed case) and `surface.loading-rows` PASS because the
label-substring matcher still finds sibling `status` nodes — identical
to Web-runner semantics (`matchNode` uses bidirectional `includes`).

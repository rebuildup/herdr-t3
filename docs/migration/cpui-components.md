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
| `src/components/ui/badge.tsx` | `ui.badge` | `crates/ui-cpui/src/components/badge.rs` | variants `default/secondary/destructive/outline/error/info/success/warning` (+`label`, see diffs); sizes `sm/default/lg/control` at `sm:` breakpoints; `StatusBadge` maps `status`→variant |
| `src/components/ui/kbd.tsx` | `ui.kbd` | `crates/ui-cpui/src/components/kbd.rs` | `Kbd` variants `default/outline`; `KbdGroup` gap row |
| `src/components/ui/separator.tsx` | `ui.separator` | `crates/ui-cpui/src/components/separator.rs` | `orientation` horizontal/vertical; ARIA `separator` via `Role::Splitter` carrier + `role_name` mapping |
| `src/components/ui/skeleton.tsx` | `ui.skeleton` | `crates/ui-cpui/src/components/skeleton.rs` | shapes `block/card/pill`; sized via `props.style.width/height` (manifest cannot express `className`); pulse matches `surface.rs` |
| `src/components/ui/switch.tsx` | `ui.switch` | `crates/ui-cpui/src/components/switch.rs` | sizes `default/sm` (thumb 16/14px → track 30×18 / 26×16 at `sm:`); `checked`/`mixed`/`disabled` static states; `role=switch` on canvas; Base UI's hidden `<input type=checkbox>` mirrored as a 1×1 `textbox` node at the page origin (see diffs) |
| `src/components/ui/toggle.tsx` | `ui.toggle` | `crates/ui-cpui/src/components/toggle.rs` | variants `default/pill/ghost/outline/segmented`; sizes `xs/sm/default/lg/compact/segmented` at `sm:` rungs; `pressed`/`disabled` static states; `role=button` + label |
| `src/components/ui/toggle-group.tsx` | `ui.toggle-group` | `crates/ui-cpui/src/components/toggle.rs` (`render_group`) | `ToggleGroup`/`ToggleGroupItem`; variant `segmented` default chrome `gap-0.5 rounded-lg bg-input/40 p-0.5`; `{size,variant}` context propagated via `MountCx::toggle_group` (mirrors `ToggleGroupContext`); `orientation=vertical` → column; `role=group` carrier canvas under the items |
| `src/components/ui/input.tsx` | `ui.input` | `crates/ui-cpui/src/components/input.rs` | sizes `sm/default/lg`; states `default/disabled`; `role=textbox` surrogate; `render_as` shared with `AutocompleteInput`; text editing/IME not wired yet (see diffs) |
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
- **Coverage**: the seed stories, the #935 display primitives
  (`ui.badge`, `ui.kbd`, `ui.separator`, `ui.skeleton`) and the #931
  overlay/form primitives (`ui.input`, `ui.dialog`, `ui.popover`,
  `ui.tooltip`, `ui.sheet`, `ui.menu`, `ui.context-menu`, `ui.select`,
  `ui.autocomplete`, `ui.command`) have CPUI ports. Every other
  manifest added later must land a CPUI component (or an explicit
  `unsupported` record) before it can run on this leg.
- **Non-semantic elements** (#935): `Badge`/`Kbd`/`Skeleton` are plain
  `span`/`kbd`/`div` on the Web leg — no ARIA role — so Structure and
  Geometry axes are `UNVERIFIED` for them by design (only
  `SEMANTIC_ROLES` nodes pair); Pixel and Semantic(text) axes carry
  the comparison. `Separator` emits ARIA `separator` on both legs
  (cpui: `Role::Splitter` carrier mapped in `role_name`); it was added
  to `SEMANTIC_ROLES` in `evaluate-story-axes.py`.
- **Badge `label` variant**: references `--label`, which is undefined
  in `src/index.css` — the Web `color-mix` is invalid and the badge
  renders unstyled; the port mirrors that (no fill, foreground text).
- **Badge font weight / Kbd outline border**: `font-medium` is a
  Text-element property in cpui and does not inherit into mixed
  (non-text) children; `Kbd` `outline`'s `border-b-2` is approximated
  as a uniform 1px border (cpui borders are uniform).
- **Skeleton sizing**: only `props.style.width`/`height` (`"160px"`)
  are honored; arbitrary `className` sizing has no manifest
  expression and is a known gap.
- **Separator geometry**: `ui.separator` Geometry FAILs are the same
  #936 font-metric root cause as `ui.spinner` (Web text line boxes
  ~20-24px vs cpui 16px shift the separator's y/x/h by ~8px); the
  rule's own w/h (1392×1, 1×stretch) is exact.
- **Interactive primitives** (#935 slice 2): `ui.switch`,
  `ui.toggle`, `ui.toggle-group` — Structure/Pixel/Semantic all PASS
  on both themes; Geometry FAILs are the same #936 font-metric root
  cause (toggle widths run ~9-15% narrow on small `text-xs` labels,
  accumulating into `x` drift across a row; heights and the
  switch track bounds are exact). `pressed`/`checked`/`mixed` are
  static props — cpui cannot hold uncontrolled toggle state across
  frames, so post-click visual state is not asserted (the evidence
  vocabulary has no `aria-pressed`/`aria-checked` observation anyway).
- **Switch hidden input**: Base UI `Switch.Root` renders a
  visually-hidden `<input type="checkbox">` that the Web runner
  observes as a 1×1 `textbox` node at the page origin; the port emits
  the same node via a `Place::At(0,0)` overlay canvas so Structure
  stays at parity. It is out of flow and never intercepts input.
- **ToggleGroup `role=group`**: the group's label is the
  concatenated descendant text (`textContent`), matching
  `labelOf`; the carrier canvas is declared before the items so it
  sits below them in the stack and does not swallow clicks.
- **Input editing**: the `ui.input` port renders the styled control
  chrome + `role=textbox` surrogate but does not wire real text
  editing, IME composition, clipboard or the focus-visible ring
  animation — `ui.text_input` state is not mounted yet. The IME/
  clipboard contract must align with `terminal.input-ime` when wired.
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

## Fault-injection parity

`--inject-fault drop-first-role-node` mirrors the Web runner: the first
manifest component node matching the case's first `role` expectation is
skipped during mount, and the run must FAIL. Verified:
`ui.button`, `ui.spinner` cases FAIL as required; `ui.alert` (no role
expect in its seed case), the #935 display primitives and
`surface.loading-rows` PASS because the label-substring matcher still
finds sibling nodes or no role expect exists — identical to
Web-runner semantics (`matchNode` uses bidirectional `includes`).
`ui.separator` (added in #935, the only new story with a role expect)
FAILs under the fault on both legs as required. `ui.switch` (role
`switch`) FAILs under `drop-first-role-node` on both legs; the #935
interactive primitives' `button`/`group` roles behave like `ui.button`.

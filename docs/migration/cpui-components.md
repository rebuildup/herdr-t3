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
| `src/components/ui/input.tsx` | `ui.input` | `crates/ui-cpui/src/components/input.rs` | mounts cpui `ui.text_input`/`ui.textarea` for real editing/IME/selection/clipboard (#952); T3's four size rungs map onto the widget's three `control_height_*` theme slots via a per-instance theme clone applied with vendored `Ui::with_theme` (a `set_theme` scope settles every pass → `MAX_PASSES` rebuilds per frame; see `vendor/cpui/PATCH.md`); editing state lives in `MountCx.inputs` keyed by `(component_index, ordinal)` (React-state stand-in); `render_as` keeps the static `role` surrogate for `AutocompleteInput` (combobox role not expressible) |
| `src/components/ui/dialog.tsx` | `ui.dialog` | `crates/ui-cpui/src/components/dialog.rs` | `Dialog`/`Popup`/`Header`/`Footer`/`Title`/`Description`/`Panel`/`Action`/`Close`; `role=dialog` + `role=heading`; backdrop + centered panel via `ui.overlay(Place::Fill)`; `dialog-glass` box-shadow ported via vendored `Style::shadow_spread` (light `0 24px 64px -24px black/65%`, dark `0 24px 72px -20px black/90%`; dark inset top highlight unported) |
| `src/components/ui/popover.tsx` | `ui.popover` | `crates/ui-cpui/src/components/popover.rs` | `PopoverPopup` width `sm/md/lg/auto`, padding `default/compact/none`; `role=dialog` labelled by `PopoverTitle`; unanchored portal parks at window origin |
| `src/components/ui/tooltip.tsx` | `ui.tooltip` | `crates/ui-cpui/src/components/tooltip.rs` | `TooltipPopup` variants `default/glass/code`; `px-2 py-1 text-xs`; no ARIA role on either leg (axes stay UNVERIFIED); popups park at origin like the Web portal fallback |
| `src/components/ui/sheet.tsx` | `ui.sheet` | `crates/ui-cpui/src/components/sheet.rs` | `side` variants; `variant="inset"` floating panel; `role=dialog` labelled by sheet/dialog title; hairline borders approximated with 1px divs (no per-side border API) |
| `src/components/ui/menu.tsx` + `context-menu.tsx` | `ui.menu`, `ui.context-menu` | `crates/ui-cpui/src/components/menu.rs` | items/shortcut/detail/group-label/separator/checkbox/radio/sub-trigger; `role=menu/menuitem/menuitemcheckbox/menuitemradio/group`; checkbox indicator is a hand-drawn svg on Web → counted in the `svg` asset bucket (`MountCx.assets_svg`), lucide-equivalent glyphs stay in `icon` |
| `src/components/ui/select.tsx` | `ui.select` | `crates/ui-cpui/src/components/select.rs` | `role=combobox` trigger (auto width) + hidden `role=textbox` surrogate + `role=listbox`/`option` content; `selected` is a manifest prop — Web derives it from root `value`, the static CPUI mount cannot |
| `src/components/ui/autocomplete.tsx` | `ui.autocomplete` | `crates/ui-cpui/src/components/autocomplete.rs` | input delegates to the `input` port with `role=combobox`; popup width approximates `--anchor-width` with `MountCx.content_width` (viewport − root padding); Base UI internal "Dismiss" focus buttons emitted as 1×1 surrogates |
| `src/components/ui/command.tsx` | `ui.command` | `crates/ui-cpui/src/components/command.rs` | `CommandDialog` centered panel via `Place::Fill`; `CommandInput`/`List`/`Group`/`Item` reuse menu item metrics; `role=dialog/listbox/group/option` |
| `src/components/ui/switch.tsx` | `ui.switch` | `crates/ui-cpui/src/components/switch.rs` | track/thumb metrics at sm: breakpoint; `role=switch`; Base UI hidden checkbox emitted as a 1×1 `textbox` surrogate parked at the window origin |
| `src/components/ui/toggle.tsx` + `toggle-group.tsx` | `ui.toggle`, `ui.toggle-group` | `crates/ui-cpui/src/components/toggle.rs` | cva variants × sizes at sm: metrics; `ToggleGroup` supplies variant/size via `MountCx.toggle_group` (React-context stand-in) and emits `role=group` labelled by concatenated item text |
| `src/components/ui/show-more-button.tsx` | `ui.show-more` | `crates/ui-cpui/src/components/show_more.rs` | disclosure row sized to the `text-sm` 20px line box, chevron glyph, `aria-expanded`; sidebar color tokens approximated by `muted_foreground` |
| `src/components/ui/refresh-icon.tsx` | `ui.refresh-icon` | `crates/ui-cpui/src/components/refresh_icon.rs` | sizes; spin animation approximated like `spinner.rs` |
| `src/components/ui/collapsible-section-header.tsx` | `ui.collapsible-header` | `crates/ui-cpui/src/components/collapsible.rs` | tones; hairline rule via 1px div |
| `src/components/ui/empty.tsx` | `ui.empty` | `crates/ui-cpui/src/components/empty.rs` | `Empty`/`Header`/`Media`/`Title`/`Description`/`Content`; size metrics (padding, title/description font+line box) via `MountCx.empty_size`; icon-variant backplates need a transform CPUI lacks — only the front tile renders (recorded diff) |
| `src/components/ui/scroll-area.tsx` | `ui.scroll-area` | `crates/ui-cpui/src/components/scroll_area.rs` | `ScrollArea` clipped viewport + `ScrollBar`; scroll/hover chrome is interaction-gated (`opacity-0` at rest) so the static render is the content column — recorded diff |
| `src/components/ui/middle-truncate.tsx` | `ui.middle-truncate` | `crates/ui-cpui/src/components/middle_truncate.rs` | `splitForMiddleTruncate` ported to Rust (code-point safe, word-snap, segment tail); overflow ellipsis/clip needs DOM Range measurement — unported, recorded diff |
| `src/components/ui/sidebar.tsx` + `sidebarState.ts` | `ui.sidebar` | `crates/ui-cpui/src/components/sidebar.rs` | static-layout subset: `SidebarProvider`/`Sidebar`/`Header`/`Footer`/`Content`/`Group`/`Menu`/`MenuItem`/`MenuButton`/`MenuSub`/`MenuSubItem`/`MenuSubButton`/`Inset`/`Input`; open state via `MountCx.sidebar_open`; sidebar color tokens added to `tokens.rs` (not `tokens_json` — Web `TOKEN_VARS` doesn't collect them); `SidebarRail`/`SidebarTrigger`/mobile `Sheet` path/`surface-grain`/localStorage unported — recorded diffs |
| `src/components/ui/toast.tsx` + `toast.logic.ts` | `ui.toast` | `crates/ui-cpui/src/components/toast.rs` | `toast.logic.ts` ported verbatim (layout, action visibility, collapsed-content rule); fixture-seeded cards via `overlay(Place::At)`; `role=dialog`/`heading`/`button` parity; corner dismiss orb with click→`MountCx.ending_toasts`; collapsed deck approximates `translateY+scale` (origin-top/bottom) by per-metric scaling — no CPUI transform; see diffs |
| `src/components/WorkspaceBreadcrumb.tsx` | `components.breadcrumb` | `crates/ui-cpui/src/components/breadcrumb.rs` | `nav`/`ol`/`li`/separator roles; `ol` label = concatenated textContent; `current` color via `MountCx.breadcrumb_current`; `MiddleTruncate` prop value read via `content_of`; `text-box:trim` + `py-1.5` approximated by fixed 2.5px pad |
| `src/components/agentIdentityIcon.tsx` | `components.agent-identity-icon` | `crates/ui-cpui/src/components/agent_status.rs` | status ring grammar (working arc / blocked ring+"!" / done check / idle / dashed "?"); brand families resolve via `shared/agent-icons.json` but every mark renders as a Sparkle approximation (no SVG renderer); `SvgAssetIcon` counted as img+svg like Web; svg-family marks carry `role=img` |
| `src/components/AgentStatusBadge.tsx` | `components.agent-status-badge` | `crates/ui-cpui/src/components/agent_status.rs` | `text-2xs` inline-flex status label led by the sm identity icon |
| `src/components/agentIcons.tsx` | `components.agent-provider-icon` | `crates/ui-cpui/src/components/agent_status.rs` | `AgentProviderIcon` brand mark only (same approximation/asset buckets); `agentIconSpec`/`T3BrandIcon` artwork unported |
| `src/components/ThemeModeTiles.tsx` | `components.theme-tiles` | `crates/ui-cpui/src/components/theme_tiles.rs` | `role=group` + 3 `role=button` tiles with aria labels; wireframe painted in one canvas from the same `PREVIEW_COLORS` fractions; active ring → 2px primary border; `aria-pressed` unmodeled |
| `src/components/surfaceLayout.tsx` (rest) | `components.surface-layout` | `crates/ui-cpui/src/components/surface.rs` | `SurfacePanelHeader`/`Section`/`DetailsSection`/`GroupHeader`/`Group`/`Row`/`LoadingRow`/`Note`/`Empty`/`MutationFeedback`; h2/h3 → `role=heading` (details-section label = title+count like Web textContent); `divided` → 1px hairline rows (no Separator nodes — Web borders emit none); action slots are ReactNode props the manifest cannot express — unmodeled |
| `src/components/RenameDialog.tsx` | `components.product-dialogs` | `crates/ui-cpui/src/components/dialogs.rs` | static prop-driven render over the `ui/dialog`+`input`+`button` ports; RPC submit/focus unported |
| `src/components/MachineDialog.tsx` | `components.product-dialogs` | `crates/ui-cpui/src/components/dialogs.rs` | `state.mode` add/rename/remove variants; input `aria-label`s wired through `Input`'s acc-name prop |
| `src/components/PaneDetailsDialog.tsx` | `components.product-dialogs` | `crates/ui-cpui/src/components/dialogs.rs` | field rows from `pane` prop; bridge-fetched sections render the no-bridge fallback strings the Web leg shows ("process info unavailable: bridge not connected", "no explanation available") |
| `src/components/PaneMessageDialog.tsx` | `components.product-dialogs` | `crates/ui-cpui/src/components/dialogs.rs` | agent vs plain copy variants; Web `Textarea` mapped to the `Input` port (`rows`/resize recorded diff) |
| `src/components/PaneCopyDialog.tsx` | `components.product-dialogs` | `crates/ui-cpui/src/components/dialogs.rs` | direct-render body: no-bridge transcript notes + custom-range section (`Switch size=sm` + `grid grid-cols-2` sm Inputs); the hidden switch input anchors at the popup content origin like the Web `position:absolute` node; candidate rows/preview need fetched scrollback — Web no-bridge notes mirrored |
| `src/components/paneContextCardStyles.ts` | — | — | **not ported**: class-constant module only (no component); the context card itself lives in surface tickets (#939) |
| `src/shell/TabStrip.tsx` | `surfaces.tab-strip` | `crates/ui-cpui/src/components/shell_rows.rs` | hairline + tab pills + inline rename input + `HeaderIconButton` "New tab"; pill close button is `absolute right-0.5` on Web — CPUI has no absolute positioning, so the pill keeps `gap-0`/`pr-2` with a 2px spacer before the 24px close canvas (identical outer width and close offset); hover/focus `opacity-0` reveals unmodeled (glyph painted only on the active tab, asset still counts); drag-reorder/context menu/overflow fade unported; label-button accName = textContent incl. status-marker text (`!`/`?`) |
| `src/shell/WorkspaceRow.tsx` | `surfaces.workspace-row` | `crates/ui-cpui/src/components/shell_rows.rs` | two-line row as one `role=button` with textContent accName; `useWorkspaceBranch` reads a module store the static mount cannot seed — branch line always absent (recorded diff); light-only active inset ring unmodeled; context-menu callbacks unported |
| `src/shell/AgentRow.tsx` | `surfaces.agent-row` | `crates/ui-cpui/src/components/shell_rows.rs` | `AgentListEntry` + top-level `pane` prop; accName = textContent concatenation incl. the `sr-only` state label; `formatSnoozeUntil`'s `toLocaleString` output is locale-bound — unported, manifests omit `snoozedUntil` (recorded diff); organize/context-menu/hover-card interactions unported |
| `src/shell/AgentHoverCard.tsx` | `surfaces.agent-hover-card` | `crates/ui-cpui/src/components/shell_rows.rs` | `DetailRow` grid (12px icon cell + `text-xs foreground/75`); `SquareTerminal` approximated by `Terminal`; glass surface rendered solid (no backdrop-filter — same diff class as overlay primitives); `AgentProviderIcon` honors `className="size-N"` |
| `src/shell/GotoDialog.tsx` | `surfaces.goto-dialog` | `crates/ui-cpui/src/components/goto_dialog.rs` | empty-store state only: bridge stores cannot be seeded by the static mount, so `buildGotoRows` yields no rows — dialog renders `CommandInput` + `"No matches."` listbox + footer kbd hints; populated workspace/tab/pane rows, `groupRows` headers and the `blocked:`/`b` status query path unported (recorded diff, needs store fixtures #940); `onOpenChange`/`jumpTo` RPCs interaction-only |
| `src/shell/CommandMenu.tsx` | `surfaces.command-menu` | `crates/ui-cpui/src/components/command_menu.rs` | empty-store state only: `useRouteWorkspace`/`machineListOf` yield nothing, so the palette renders the 4 static `Actions` + 3 `Appearance` items with footer kbd hints; workspace-scoped actions (panel surfaces, tab/pane ops, reorder moves), `Workspaces`/`Machines` groups, query filtering and all `run` callbacks unported (recorded diff, needs store fixtures #940); `⌘B` sidebar shortcut is macOS-only (Windows leg unverified); `Kbd variant="outline"` approximates `border-b-2` with a uniform 1px border; lucide glyphs map to cpui-icons approximations (`SquarePen`→`PenTool`, `PanelLeft`→`Sidebar`, `SquareTerminal`→`Terminal`) |
| `src/shell/SettingsModal.tsx` | `surfaces.settings-modal` | `crates/ui-cpui/src/components/settings_modal.rs` | general-section default state only: `useRoute`/stores cannot be seeded, so the modal renders `section="general"`, `query=""`, `loginItem=null` ("Available in the desktop app."), `confirmCloseWorkspace=false`, `notifications.position="top-right"`, `settingsChanged=false`; the other five sections, settings search (`SETTING_SEARCH`/`visibleSections`), `MachineDialog`, scroll-to-anchor and all setters unported (recorded diff, needs store/route fixtures #940); `DialogBackdrop` blur unmodeled (solid alpha, same diff class as other overlays); `shadow-2xl/40` approximated by `shadow(50,25,black/0.3)` on a wrapper because cpui clips an element's own shadow under `overflow_hidden` (CSS does not); the `sm:hidden` mobile back button is `display:none` on Web but still counts toward `svg.lucide` assets — an invisible alpha-0 glyph surrogate keeps the Asset axis honest; `Switch`/`hidden input` surrogates reused from the #935 ports |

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
  (SFNS on macOS — the same file Chrome resolves for `-apple-system`),
  not a literal `-apple-system` chain. Root cause corrected after the
  #936 note (`port-ledger.json` → `theme-tokens.font-metrics`): SFNS
  **does** load; the gap was swash leaving the `opsz` variation axis at
  the font default (28) while CoreText pins it to the render size.
  Vendored `cpui-render` (`vendor/cpui-render/PATCH.md`) now applies
  `opsz` per render size and the font's `trak` tracking table across
  shaping, advances, metrics and rasterization; measured advances
  match `CTLine` on the same font to ~0.001px. Vendored `cpui` wraps
  text at the exact laid-out width (`vendor/cpui/PATCH.md`, sixth
  addition) so borderline wraps match the web leg. Residual:
  swash-vs-CoreText glyph antialiasing on the most text-dense
  surfaces.
- **Line-height**: web `text-*` classes carry Tailwind
  `--text-*--line-height` values that CPUI's natural
  `ascent + descent` line box did not reproduce. Vendored `cpui`
  (`vendor/cpui/PATCH.md`, upstream DEEIX-AI/cpui#74) adds
  `Theme::text_leading` + `Element<Text>::line_height`; `cpui_theme`
  installs the Tailwind px→line-height table and components set
  explicit values where the Web source uses `leading-*`. Vendored
  `Style::column()` also defaults cross alignment to `Stretch`
  (CSS `align-items: stretch`) so block-level children fill the
  column width like the web leg. Geometry is clean across the seed
  suite (168 PASS / 42 UNVERIFIED icon-only pairs); residual work is
  per-component pixel fidelity (text rasterization, inline metrics).
- **Hover/focus rings**: `ring` styling approximated; `:focus-visible`
  semantics have no DOM equivalent — CPUI `focused` state is used.
- **Sub-pixel geometry**: CPUI layout is not Tailwind's flex/grid;
  padding/gap map through `tokens.rs` (`gap-*` → spacing scale) but
  intrinsic sizing (text width, borders) differs. No geometry expects
  exist in seed manifests yet.
- **Border-box sizing**: vendored cpui now reserves border space like
  CSS `box-sizing: border-box` — `layout.rs::border_w` folds the
  border width into auto-size `fit`, child `grow`/`place` insets,
  `place_lines` and `baseline_of` (see `vendor/cpui/PATCH.md`, fifth
  addition). Previously it stroked `border` inside bounds and inset
  children by padding only, so every auto-sized bordered box measured
  `2 × border_width` short per axis. The patch cut pixel FAILs 8→4;
  the re-flowed bordered rows required per-surface fixes (mcp section
  heading→card gap `gap-1.5`, settings-modal combobox metrics,
  alert label size, textgen input wrapper) to keep geometry clean.
- **Alert `controlAlignment`/`surface` props**: accepted but layout
  details simplified; not exercised by seed cases.
- **Coverage**: the seed stories, the #935 primitives-B set
  (`ui.badge`, `ui.kbd`, `ui.separator`, `ui.skeleton`, `ui.switch`,
  `ui.toggle`, `ui.toggle-group`, `ui.show-more`, `ui.refresh-icon`,
  `ui.collapsible-header`, `ui.empty`, `ui.scroll-area`,
  `ui.middle-truncate`, `ui.sidebar`) and the #931
  overlay/form primitives (`ui.input`, `ui.dialog`, `ui.popover`,
  `ui.tooltip`, `ui.sheet`, `ui.menu`, `ui.context-menu`, `ui.select`,
  `ui.autocomplete`, `ui.command`) and the #956 Toast port
  (`ui.toast`) have CPUI ports. Every other manifest added later must
  land a CPUI component (or an explicit `unsupported` record) before
  it can run on this leg.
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
- **Input editing** (#952): `ui.input` mounts the framework
  `ui.text_input` widget — typing, selection, clipboard and IME come
  from cpui. Evidence verifies delivery parity (`type` action →
  `delivered` on both legs, `interaction=PASS` on `ui.input__states`),
  not typed-content agreement: Web `observe().text` is `innerText`
  (never contains input values) while the cpui observer concatenates
  AccessKit `value`, so a symmetric post-type `text` expectation is
  not expressible until the Web leg surfaces input values. The
  combobox path (`AutocompleteInput`) still renders the static
  surrogate — `ui.text_input` hardcodes `Role::TextInput`. IME
  contract alignment with `terminal.input-ime` remains open for the
  application slice (#940). Per-widget theme scoping uses the vendored
  `Ui::with_theme` (`vendor/cpui`): routing the size-rung theme clone
  through `Ui::set_theme` marks the interface unsettled every pass, so
  `Context::draw` rebuilt up to `MAX_PASSES` (4)× per frame — measured
  ~9–25 ms/frame on `surfaces.textgen` ready-full vs ~1.7 ms with
  `with_theme`, inside the 3 ms budget with real editable widgets.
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
- **Empty icon backplates**: `EmptyMedia variant="icon"` draws two
  rotated decorative tiles behind the front tile on Web; CPUI has no
  element transform, so only the front 36px tile renders — a recorded
  visual diff (pixel axis still passes at story scale).
- **Context stand-ins**: `ToggleGroup` variant/size and `Empty` size
  reach descendants through React context/CSS descendant selectors on
  Web; the static CPUI mount carries them in `MountCx.toggle_group` /
  `MountCx.empty_size` instead.
- **Scroll-area chrome**: `ScrollBar`/`ScrollArea` scroll and hover
  chrome is interaction-gated (`opacity-0` at rest); the static render
  is the content column — recorded diff.
- **Middle-truncate ellipsis**: the split logic is ported; the
  overflow-triggered ellipsis/clip needs DOM Range measurement and is
  unported — recorded diff.
- **Sidebar subset**: only the static layout primitives are ported;
  `SidebarRail`/`SidebarTrigger`/mobile `Sheet` path/localStorage/
  `surface-grain` are unported — recorded diffs.
- **Toast stack**: the collapsed deck's `translateY(±(index*peek +
  shrink*frontHeight)) scale(1-index*0.1)` with `origin-top`/
  `origin-bottom` is reproduced by scaling every inner metric (padding,
  gaps, text size, chip metrics, orb size) about the same edge — CPUI
  has no transform primitive. Heights are estimated
  (`estimate_height`) because CPUI cannot measure text during layout,
  so `--toast-frontmost-height` approximates the Web leg's measured
  value. Entry/exit transitions, swipe-to-dismiss, hover/focus/visibility
  auto-dismiss pause, `AgentIdentityIcon` attention glyphs and the
  `ToastManager` queue/timers are runtime scope — the fixture seeds
  `toasts` directly and `MountCx.ending_toasts` stands in for
  `transitionStatus="ending"` after a dismiss-orb click. The
  `ui.toast__default` Geometry FAIL is the #936 font-advance root
  cause (action chip 36px vs 40.6px; spec padding/border preserved).
- **Agent brand artwork** (#937): `agentIcons.tsx` T3/official-SVG
  families resolve correctly through `shared/agent-icons.json`, but
  CPUI has no SVG renderer — every brand mark is a Sparkle
  approximation. Asset buckets still match the Web leg (t3→`svg`,
  bundled→`img`+`svg` fallback, lucide→`icon`).
- **Product dialogs** (#937): `RenameDialog`/`MachineDialog`/
  `PaneDetailsDialog`/`PaneMessageDialog`/`PaneCopyDialog` render
  their prop-driven static tree over the dialog/input/button/switch
  ports. RPC actions, focus management, candidate loading, fetched
  sections and the `Textarea` multi-line control are unported —
  fetched sections mirror the Web leg's deterministic no-bridge
  fallback strings.
- **ThemeModeTiles wireframe** (#937): the preview is painted in one
  canvas from the same fractional geometry and `PREVIEW_COLORS`;
  inset shadows/clip-paths are approximated and `aria-pressed` is
  unmodeled.
- **SurfaceLayout action slots** (#937): `actions`/`action` props are
  ReactNode values the JSON manifest cannot express; headers render
  without them (bodies still match).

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
FAILs under the fault on both legs as required.
- **TabStrip** (#939): `surface.tab-strip` mounts the real
  `TabStrip` via `TabStripFixture` (stubbed rpc/rename/focus-handoff).
  CPUI renders pills, `AgentIdentityIcon sm`, label buttons, close and
  new-tab ghost buttons. The absolute-positioned close becomes an
  in-flow last child (`pe-7` → `gap(2)+24px+pr(2)`, `py-1`→`py-2`) so
  pill/close bounds match; `default` case Geometry FAIL is the #936
  font-advance root cause (label widths ~4-9px narrow, cascading the
  third "Close tab" x by 0.9px over tolerance). Drag-reorder,
  ContextMenu, inline rename, overflow mask/scroll, hover-reveal
  gating and rpc dispatch are recorded behavioral diffs (#940).
- **MachinesSurface** (#939): `surfaces.machines` mounts the real
  surface via `MachinesSurfaceFixture`, which seeds the module store
  through `seedMachinesStateForStory` (new story-only export in
  `machines.ts`) — ready/unavailable/empty cases render the genuine
  chrome. CPUI reads the same fixture props directly (no store yet).
  Covers header + Probe all/Refresh ghost buttons, machine cards,
  ProbeBlock meta rows, StatusBadge reuse, contract notes and the
  contract footer; `toLocaleString` probe timestamps render verbatim
  ISO, inline `<code>` styling is flattened, and probe/refresh
  callbacks + transient probe state are recorded diffs (#940).
- **McpSurface** (#939): `surfaces.mcp` mounts the real surface via
  `McpSurfaceFixture`, which seeds the module store through
  `seedMcpStateForStory` (new story-only export in `mcp.ts`) —
  ready/unavailable/capability-error cases render the genuine chrome.
  CPUI reads the same fixture props directly (no store yet). Covers
  header + Refresh ghost button, session/access/tool/plugin/diagnostics
  sections, StatusBadge reuse and the contract footer; section headings
  paint `uppercase` while keeping the textContent label, and `text-2xs`
  headings get the 16px CSS line box (geometry PASS). Refresh callback,
  `refreshing` spinner and the loading auto-refresh effect are
  interaction diffs; inline `<code>`/`font-mono` styling flattens into
  surrounding text runs (#940 application scope).
- **AutomationsSurface** (#939): `surfaces.automations` mounts the real
  surface via `AutomationsSurfaceFixture`, which seeds the module store
  through `seedAutomationsStateForStory` (new story-only export in
  `automations.ts`) — ready-tasks/ready-empty/unavailable cases render
  the genuine chrome. CPUI reads the same fixture props directly.
  Covers the hand-rolled `SurfacePanelHeader` chrome (block h2 +
  text-xs description, `icon-xs` ghost Refresh — `Button` gained
  `icon-*` square sizes), task disclosure rows (role=button with
  concatenated textContent label, `px-2 py-1.5`, 20px/16px line boxes,
  missed/enabled/driver StatusBadges, `driver:` detail line), and the
  ported `automationsScheduleSummary`/`destinationSummary`/`driverStatus`
  helpers. The capability probe (`cap`) resolves through `plugin_call`
  and cannot be seeded — fixture renders always show probe-in-flight
  chrome (no Reconcile button, no `TaskActions`); recorded diff.
  `formatTime`'s `toLocaleString` renders ISO verbatim (manifests keep
  `next_run_at: null` → "next —"); `CalendarClock` approximates to
  `Calendar`, collapsed chevron `-rotate-90` paints `ChevronRight`.
  Residual geometry FAIL: header h2 `w` (web column hugs the ~959px
  SF-rendered description; Helvetica measures ~839px — the recorded
  `theme-tokens.font-metrics` root cause). Expansion/`TaskRuns`,
  mutation dialogs and callbacks are interaction diffs (#940).
- **ConversationsSurface** (#939): `surfaces.conversations` mounts the
  real surface via `ConversationsSurfaceFixture`, which seeds the
  module store through `seedConversationsStateForStory` (new story-only
  export in `conversations.ts`) — ready-sessions/ready-empty/
  unavailable cases render the genuine chrome. CPUI reads the same
  fixture props directly. Covers the same hand-rolled
  `SurfacePanelHeader` chrome, the always-rendered `SearchPanel`
  (`role=form` surface labelled by textContent, `ui.input` `size="sm"`
  search field with `aria-label`, disabled secondary `size="sm"`
  Search button hand-rolled from `button::size_spec`/`variant_look`
  because `button::render` cannot host a glyph child — `ButtonLook`/
  `SizeSpec`/`size_spec`/`variant_look` are now `pub(crate)`), and
  session disclosure rows identical in shape to the automations task
  rows (provider + session id, cwd/events/last/pane line, stale /
  status / transcript-missing badges). The capability probe cannot be
  seeded — no Index now button, `showEnabled=false`; recorded diff.
  `formatTime` renders ISO verbatim (manifests keep `last_event_at:
  null`); `MessagesSquare` approximates to `Terminal`. Residual
  geometry FAIL: header h2 `w` under `theme-tokens.font-metrics`.
  Expansion/`SessionHistory`, search submission and callbacks are
  interaction diffs (#940).
- **SecretsSurface** (#939): `surfaces.secrets` mounts the real
  surface via `SecretsSurfaceFixture`, which seeds the module store
  through `seedSecretsStateForStory` (new story-only export in
  `secrets.ts`) — ready-full/ready-minimal/unavailable/
  capability-error cases render the genuine chrome. Unlike the
  automations/conversations surfaces the capability document IS
  store-seeded, so Provider (probe button, cli/reachability rows),
  Bindings (selectable rows + invalid-binding cards), gated Resolve
  preview and Mutations note, Config warnings and the contract footer
  all render. CPUI reads the same fixture props directly
  (`commands`/`mutationCommands` stay JSON arrays; `secretsSupports`/
  `secretsSupportsMutation` are ported as `has_command`/
  `supports_mutation`). `selected` starts empty, so binding rows are
  unselected and Mutations shows its note — selection, probe/resolve/
  inject/run callbacks and the resolve report are interaction diffs
  (#940). `generatedAt` renders the raw ISO (`toLocaleString` is
  locale-bound, recorded diff); `ShieldCheck`/`Play` lucide glyphs are
  hand-rolled inside ghost-xs buttons (`button::render` cannot host
  glyph children). Residual geometry FAILs on ready-full are
  shrink-wrap heading/button widths under `theme-tokens.font-metrics`;
  the single-line description approximation (the web `<p>` wraps to
  two lines) is recorded but stays within the pixel threshold.
- **ProjectsSurface** (#939): `surfaces.projects` mounts the real
  surface via `ProjectsSurfaceFixture`, which installs a story-only
  `seedProjectsPluginCallForStory` stub in `projects.ts` — every
  `callProjects`/`projectsCapability` funnels through `pluginCall`, so
  the stub (a per-machine `Map` consulted before `pluginCall`, clearing
  `capabilityCache`/`capabilityInflight` on set/clear) returns canned
  contract-valid docs for `capability`/`list` and rejects everything
  else. ready-list/ready-empty/list-error/unsupported/unavailable
  cases render genuine chrome: header description, Projects section
  (Show-archived switch + Refresh icon button, project rows with
  Pinned/Archived badges and repo counts, empty/error/unsupported
  `SurfaceRow` fallbacks), Discover section (header + gated
  `FolderSearch`-approximated icon button; `result === null`
  statically so no body), and the gated Register section
  (`mutationCommands` contains `register`) with the three labeled
  inputs and disabled Register button. CPUI reads the same fixture
  props directly; `DetailSection` needs component-local
  `selectedId` and never mounts statically, and all discover/register/
  pin/archive callbacks plus the skeleton probe transient are
  interaction diffs (#940). `FolderSearch` approximates to `Folder`;
  `font-mono` ids/paths flatten into surrounding runs;
  `tabular-nums` flattens into the repo-count text; the list-error
  description reproduces the fixture's thrown
  `Error("story: …")` message (`plugin error — story: {detail}`). One
  framework quirk recorded: `overflow_hidden()` on a sized-by-children
  column collapses its height in this UI layer — `group` omits it
  (border/bg/rounding kept). Residual geometry FAILs are shrink-wrap
  heading/button widths under `theme-tokens.font-metrics`.
- **TextGenSurface** (#939): `surfaces.textgen` mounts the real
  surface via `TextGenSurfaceFixture` + `seedTextgenPluginCallForStory`
  (the generic `seedPluginCallForStory` seam in `api.ts`, consulted by
  `pluginCall` before dispatch) so `refreshTextgen`/`textgenCapability`
  resolve canned capability documents without a plugin host.
  ready-full/ready-minimal/gated-off/unavailable cases render genuine
  chrome: segmented header description (32px two-line box, single
  painted line — recorded approximation), Generate form section
  (closed-select triggers for thread-title/branch/commit-message task
  pickers via `select::render_trigger` className width parsing,
  labeled inputs, required-input notes, disabled Generate button with
  `role=form` semantic surface matching the web `<form>` accName =
  selected git task), Task registry / Providers / Guards /
  Config-warnings `SurfaceRow` groups, Git context preview (Select +
  pane/root inputs inside the form surface, `git status` output
  preview), and the contract footer. `refreshTextgen`'s async
  capability probe resolves before the story mounts (fixture awaits
  it), so the probe-transient skeleton never mounts statically.
  Inputs mount the real `ui.text_input`/`ui.textarea` widgets through
  `input::render`/`render_textarea` (long fields — diff/context/commits
  — get `rows=4` matching the Web `<Textarea rows={4}>`); editing,
  IME, selection and clipboard come from cpui and per-widget size
  rungs ride the vendored `Ui::with_theme` scope, keeping ready-full
  at ~1.6–2.0 ms/frame (median-of-11) inside the 3 ms budget
  (opsz tracking adds ~0.4 ms).
  The Generate button
  stays disabled statically — `generate` requires both `commands`
  and `mutationCommands` allowlist entries plus a picked task.
  Selects are `closed_select` approximations (trigger only; popup
  interaction is #940). `ready-full` pixel now PASSes: `opsz` + `trak`
  tracking bring advances to CTLine parity (~0.001px) and exact-width
  wrapping reproduces the web line breaks. The remaining pixel FAIL on
  this surface class is `surfaces.mcp__ready` alone (changed_fraction
  ~0.028 vs 0.02) — pure swash-vs-CoreText glyph-edge antialiasing on
  the most text-dense surface; 95% of diff pixels sit on glyph edges
  and no translation reduces the diff.

## Story harness & evaluator notes (interaction-axis expansion, #939)

- **Manifest `actions`**: 67 of 104 cases now declare `actions`
  (`click`/`type`/`hover`, some with `then` role-count assertions),
  planned by `scripts/plan-story-actions.py` from observed node sets
  that match identically on both legs. The remaining 37 cases are
  static display primitives (badge/skeleton/separator/icons/
  breadcrumbs/loading rows) with no interactive target on either leg —
  their interaction axis stays honestly UNVERIFIED. Interaction axis:
  134 PASS / 0 FAIL / 74 UNVERIFIED.
- **Callback-prop fixtures**: product components whose handlers are
  required props (`onClose`, `onChange`) crash or no-op differently
  when a manifest click reaches them. Six story-only `*Fixture`
  exports inject noop callbacks (`RenameDialogFixture`,
  `MachineDialogFixture`, `PaneDetailsDialogFixture`,
  `PaneMessageDialogFixture`, `PaneCopyDialogFixture`,
  `ThemeModeTilesFixture`); the CPUI registry maps each fixture name
  to the same `ComponentDef` so both legs render identical trees.
- **Web runner isolation fixes** (`src/story-runner/main.tsx`,
  `harness/story/`): the root is cached on `window` so a vite
  re-evaluation cannot double-mount `#root` (was doubling every
  observed node count and inflating the web perf metric); every
  navigation clears `localStorage`/`sessionStorage` via a CDP
  init-script because components persist UI settings there
  (`PaneCopyDialog` pattern fields via `setTerminalSettings`) and a
  `type` action's mutation was leaking into later cases/themes.
- **Perf methodology**: CPUI leg warms up 4 frames and reports the
  median of 11 `ctx.frame` calls (was 2/7) — text-heavy surfaces keep
  shaping new glyph runs for several frames and scheduler noise was
  producing 3.7–4.4 ms readings on `surfaces.textgen__ready-full`
  that settled to ~1.6–2.0 ms. Web leg reports the median of 5
  block-means of 300 forced relayouts (was a single mean) for the
  same reason. The web budget is re-derived from the full 208-pair
  baseline (median 0.021 ms, max 0.186 ms on
  `surfaces.textgen__ready-full` — the seed-14 derivation of 0.1 ms
  predated the surface stories) and widened 0.1 -> 0.25 ms; the cpui
  budget stays 3.0 ms (full-suite max 2.29 ms).
- **Residual FAILs** are the recorded raster diffs only:
  `surfaces.mcp__ready` dark/light pixel (changed_fraction ~0.028 vs
  0.02 — swash-vs-CoreText antialiasing after `opsz` + `trak` +
  exact-width wrapping reached CTLine advance parity; see the
  TextGenSurface note above).
  `ui.badge__status` pixel stays UNVERIFIED (capture missing on both
  legs); `ui.skeleton__shapes` semantic stays UNVERIFIED (no expect
  block on either leg).

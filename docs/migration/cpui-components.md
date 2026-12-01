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

Shared infrastructure: `crates/ui-cpui/src/{tokens,mount,observe,story_app}.rs`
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
- **Coverage**: only the four seed stories above have CPUI ports.
  Every other manifest added later must land a CPUI component (or an
  explicit `unsupported` record) before it can run on this leg.

## Fault-injection parity

`--inject-fault drop-first-role-node` mirrors the Web runner: the first
manifest component node matching the case's first `role` expectation is
skipped during mount, and the run must FAIL. Verified:
`ui.button`, `ui.spinner` cases FAIL as required; `ui.alert` (no role
expect in its seed case) and `surface.loading-rows` PASS because the
label-substring matcher still finds sibling `status` nodes — identical
to Web-runner semantics (`matchNode` uses bidirectional `includes`).

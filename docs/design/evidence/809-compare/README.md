# Electron↔GPUI state-matched comparison — #809 leg 2

Program #801. Second full-matrix run: both legs now capture the same
isolated `ht3gpui` fixture (two workspaces `ui-a`/`ui-b`, scrollback
panes) at 1440x900@2x, dark-pinned where applicable.

> **r2/r3/r4 regeneration (three fixture/capture fixes).** Round 1:
> the first Electron leg ran with the maintainer's real
> `XDG_STATE_HOME`, so `endpoints.json` exposed three saved SSH
> machines (Windows / Ubuntu WSL / Lab Windows) that the GPUI leg
> (isolated `XDG_STATE_HOME=/tmp/hoxay-gpui-states-state`) never saw —
> Pass-A round 1 flagged the asymmetric sidebar machine tree. Round 2
> fixed that (`XDG_STATE_HOME` + fresh `HERDR_T3_CDP_PROFILE`) but
> exposed a second asymmetry: the Electron leg does not reseed the
> fixture, so it captured the `ht3gpui` session *after* the GPUI leg's
> own state sequence had mutated it (extra split panes, changed
> focus). Round 3 reseeds before each leg (`UI_RESEED=1` in
> `capture-evidence.ts`, self-seed in `capture-gpui-states.ts`). Round
> 4 fixed the capture method itself: `screencapture -R` grabs whatever
> is on screen — an Adobe After Effects floating panel occluded the
> canvas mid-run — so both GPUI legs now capture the window directly
> (`screencapture -l<windowid>` via `scripts/gpui-window-id.swift`,
> resolved by owner PID). All pairs + `manifest.json` regenerated.
> Prior rounds preserved under `reviews-r1-contaminated/`
> (machine-list asymmetry), `reviews-r2-session-drift/`
> (post-mutation session state) and `reviews-r3-occluded/` (screen-
> region occlusion); `reviews/` holds the clean r4 pass.
>
> **r4 metric note.** Changed-pixel fractions dropped from ~17–19%
> to 0.5–5.5% once chrome aligned — the residual is now dominated by
> the known GPUI terminal-canvas defect (#853: attach/data flow but
> no glyphs paint) plus renderer-inherent text rasterization.

- Electron leg: `scripts/capture-evidence.ts` (extended this leg) →
  `docs/design/evidence/809-electron/` — 20 PNGs, every state DOM-
  or session-asserted before capture.
- GPUI leg: `scripts/capture-gpui-states.ts` via `HOXAY_UI_RPC` →
  `docs/design/evidence/gpui-states/` — 28 states, zero skips
  (see its README for method and baseline groups).
- Pairing: `scripts/compare-evidence.py` → this dir's diff heatmaps,
  side-by-sides and `manifest.json` (committed; PNGs gitignored).

## Pair inventory (20 pairs)

01-shell-default, 02-workspace-b, 03-workspace-a, 04-sidebar-collapsed,
05-sidebar-restored, 06-command-palette, 08-goto-picker,
10-settings-general, 11-settings-appearance, 12-settings-closed,
13-pane-split-right, 14-pane-zoomed, 15-pane-unzoomed, 16-theme-light,
17-theme-dark, 18-theme-system, 19-context-menu-workspace,
20-context-menu-pane, 26-narrow-viewport, 28-right-panel-usage.

## Metrics (mean abs diff per channel / changed-pixel fraction)

All pairs verdict `review` — expected: two different renderers
(Chromium vs GPUI/ghostty) never reach pixel equality; triage judges
diff regions, not scalars. r4 range: mean 4.1–19.4, changed 0.6–5.5%
(r3 contaminated range was mean 15.9–26.2, changed 5.2–18.7%).

Region analysis (per-channel mean abs diff, sampled grid):

| region | typical range | reading |
|--------|---------------|---------|
| sidebar (x<19%) | 3–19 | chrome closest to parity; spike at 04-sidebar-collapsed (18.9) — collapsed-rail glyphs/width differ |
| topbar (y<6%) | 7–14 | moderate — font metrics + cluster layout |
| canvas_mid | 30–37 | dominant diff source across ALL states — terminal glyph rasterization (ghostty vs Chromium canvas), cursor phase, scroll position |
| right (x>78%) | 8–23 | context-menu pairs highest (menu anchor approximation + item metrics); panel pair lowest-ish (11.3) |

## Findings for triage

1. **[spec-mismatch — accepted] Terminal canvas dominance.** The
   mid-canvas region carries ~3–5x the chrome diff in every pair.
   Attribution: font rasterization, cell metrics, cursor blink phase
   and scroll position are renderer-inherent; NOT a layout defect.
   Follow-up: semantic assertions (#810 scenarios) cover terminal
   state where pixels cannot.
2. **[spec-mismatch — recorded] Right-panel body.** GPUI
   `28-right-panel-usage` renders the #806 placeholder ("opens as a
   dialog…") inside the real docked container; Electron renders the
   live Usage surface. Container chrome is the comparable layer;
   body parity is the #716 surface-body boundary, not a #806 defect.
3. **[spec-mismatch — recorded] Context-menu anchors.** GPUI menus
   open at fixed region anchors (no pointer in `HOXAY_UI_RPC`);
   Electron menus open at real click points. Item lists are the same
   handlers; position delta is a transport approximation, documented
   in `gpui-states/README.md`.
4. **[gap — Electron leg] notices-toast.** No deterministic
   notice-injection path exists on the Electron side (attention
   notices need a real agent status transition the fixture does not
   produce). GPUI `24-notices-toast` stands alone this leg.
5. **[gap — GPUI leg] plugins docked surface.** GPUI
   `22-right-panel-plugins` has no Electron counterpart (Electron's
   docked surfaces exclude `plugins`); unpaired by design.
6. **[spec-mismatch — recorded] Narrow viewport.** Electron 480px
   leg renders the mobile sheet; GPUI floors at 640px min-size and
   has no sheet-sidebar port — the paired `26-narrow-viewport`
   (680px) still shows the sidebar-vs-sheet layout delta. Candidate
   fix ticket if sheet parity is in scope for a later ticket.
7. **[watch → measured] Collapsed-sidebar rail.** `04-sidebar-collapsed`
   is the highest sidebar-region diff. Column-luminance measurement:
   expanded sidebar content edge lands at x≈520–560 (2x px ≈ 260–280
   CSS px) on BOTH legs — widths agree; the residual diff is glyph/
   icon metrics inside the rail, not geometry. Still worth a Pass-B
   look but downgraded from structural suspect to cosmetic.
8. **[defect → #853] Terminal canvas blank.** Every r4 GPUI capture
   shows a uniform `(17,17,17)` canvas — attach + `terminal_data`
   frames flow (diag.jsonl) and panes hold scrollback, but no glyphs
   paint. Electron shows live `seq` scrollback. Filed as #853; it
   dominates the canvas-region diff in all 20 pairs and must be fixed
   before canvas pixels are meaningful evidence.
9. **[defect — chrome parity, ticket pending] Sidebar/topbar/footer
   chrome deltas.** Confirmed in code + OCR: workspace-row meta format
   (`1t · 1p` vs `1 tab(s) · 1 pane(s)`), missing branch/machineLabel
   and `AgentIdentityIcon`, persistent × close (Electron: context-menu
   only), breadcrumb separator `/` vs `›` + machine label case,
   extra "Plugins" topbar toggle (no Electron counterpart), sidebar
   footer status pill vs Electron's attention+settings utility row.
   Candidate fix ticket under #801.

## Unpaired GPUI states (baselines by design)

07/09/12/21/23/25/27 resolve to earlier frames (md5-verified in the
GPUI README); 22/24 are the gaps above; 11-narrow/12-narrow-sheet
are Electron-only extras kept for the mobile-sheet record.

## Review status

Pass A/B independent visual review is **pending reviewer
availability**: the prescribed `codex exec` multimodal path hit its
usage limit and the `claude` CLI sign-in is billing-blocked at
capture time. Artifacts are ready — `.side.png` pairs per state plus
the diff heatmaps; rerun the review when a vision-capable reviewer
is reachable rather than treating self-inspection as the independent
pass (visual-review skill: independent cold review is a separate
layer). Findings above are from pixel/region analysis, labeled as
such.

## Next

Pass A/B visual review per `docs/design/verification.md` on the
side-by-side sheets feeds defect `[defect]`/`[spec-mismatch]`/
`[suggestion]` classification; actionable items become fix tickets
under #801. RC retains the comprehensive final visual evaluation.

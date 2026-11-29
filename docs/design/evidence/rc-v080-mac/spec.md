# RC evidence: hoxay v0.8.0 candidate (macOS)

Candidate: `release-0-8-0` @ `4db5ece` (`4db5ece86eef4132223755c4c09869de6593ee94`),
product version `0.8.0`.

Scope: issue #665 (W6 of the #659 brand-migration program) — the v0.8.0 RC
acceptance leg on macOS, plus the aggregated #640 re-measurement at the
same SHA.

## 1. Candidate identity

- commit `4db5ece` — `release-0-8-0` HEAD at freeze time
- `package.json` version `0.8.0`
- packaged artifact `release/mac-arm64/hoxay.app` (electron-builder,
  `productName: hoxay`, `appId: com.github.rebuildup.herdr-t3`)
- host: macOS darwin arm64, herdr 0.9.5, loadavg 30–43 during the runs
  (another build session was running on the same host — absolute timings
  are environment dependent, the verdicts are not)

## 2. Product surface

| Surface | Expected | Measured | Verdict |
| --- | --- | --- | --- |
| `CFBundleName` | `hoxay` | `hoxay` | PASS |
| `CFBundleIdentifier` | `com.github.rebuildup.herdr-t3` (upgrade identity, ADR-0038 §3) | `com.github.rebuildup.herdr-t3` | PASS |
| `CFBundleShortVersionString` | `0.8.0` | `0.8.0` | PASS |
| icon provenance | sha256 == `docs/brand/icon-manifest.json` → `build/icon.icns` | equal | PASS |
| stable identifiers (`bun scripts/check-stable-identifiers.ts`) | 9/9 preserved | 9/9 | PASS |
| migration readiness gate (`bun scripts/check-migration-readiness.ts`) | `READY-PENDING-RC` | `READY-PENDING-RC` (`os-real-device` deferred to this leg) | PASS |

## 3. User data continuity

All legs ran the **packaged** app (`hoxay.app`) against an isolated herdr
session (`ht3rc080`) with `HERDR_T3_PROFILE=dev`, so the maintainer's real
profile was never touched.

### 3.1 Fresh install (no prior profile)

- the app created the profile directory from scratch and reached a live
  herdr snapshot (`bridge-status.json` `ok: true`)

### 3.2 Upgrade from a pre-rename (v0.7.0) profile

- every entry of the legacy profile (`herdr-t3-dev`, 6 699 files) was
  copied forward into `hoxay-dev`
- the app logged `userData.migrated` (diag log `<userData>/logs/herdr-t3.log`)
- the legacy directory was **retained and untouched** (6 699 files before
  and after) — the rollback path
- a second launch did **not** copy again (one-shot; the profile file count
  was unchanged)

### 3.3 Defect this leg found — fixed before the freeze (#681 / PR #682)

The first RC run failed the upgrade leg: `adoptLegacyProfileDir` skipped
the copy because it treated an existing target directory as "already
migrated". Electron creates the `userData` directory **before the app
becomes ready**, so the target always existed and the copy-forward never
ran — a v0.7.0 user's settings would have silently reset on upgrade.

Fix (PR #682): copy the legacy profile *into* the existing target
(`cpSync` merges the source contents into an existing destination), record
a `.hoxay-profile-migration` marker so the copy stays one-shot, and never
overwrite a target that already holds user state. The unit test now
reproduces the Electron behaviour instead of assuming an absent target.

## 4. herdr continuity

- the client attached to an existing herdr session, kept the session's
  panes across a client restart (1 pane alive after the restart) and
  reported a fresh successful snapshot through `bridge-status.json`

## 5. #640 re-measurement at the candidate SHA

Evidence: `docs/design/evidence/tui-parity/4db5ece8/` (`report.json`,
`findings.json`). Shared baseline updated: `quality/tui-parity/baseline.json`.

### 5.1 Phases

| phase | verdict | measurement |
| --- | --- | --- |
| capability | PASS | 102 herdr methods vs 39 implemented, all classified |
| efficiency | PASS | static action-count comparison |
| floor | PASS | shared herdr cost: `session.snapshot` p50 290 ms, `workspace.focus` p50 208 ms |
| tui | PASS | herdr TUI leg: first frame 213 ms, workspace switch 572 ms, input 705 ms, scroll 666 ms |
| gui | **FAIL** | `startup.operable`: spawn→operable exceeded the 5 s contract (sidebar ready 16 720 ms at loadavg ~30) — the documented Electron/Chromium spawn floor (`docs/design/migration-policy.md` §8, #609). Every interaction sample that ran after the app was up was inside its deadline: workspace switch 49 ms (TUI leg: 572 ms), scroll 391 ms, input 421 ms |
| pane-ops | **FAIL** | the GUI leg of the canonical pane-op sequence did not complete (the TUI leg did) — same shape as the previous RC run |
| workflow (gui) | **FAIL** | 5/6 tasks (see 5.2) |
| workflow (tui) | **FAIL** | 5/6 tasks (see 5.2) |

### 5.2 The development-workflow corpus (6 tasks, both clients)

| task (dimension) | herdr TUI | hoxay (packaged) | note |
| --- | --- | --- | --- |
| `terminal.editor.roundtrip` (terminal compatibility) | PASS (20.2 s) | PASS (30.1 s) | real Neovim, the file content on disk is the verdict |
| `terminal.scrollback.read` (information visibility) | PASS (13.8 s) | **FAIL** (30.0 s, deadline) | the wheel does not move `offset_from_bottom` — the known #638 deficit |
| `agents.visibility` (agent management) | PASS (3.9 s) | PASS (3.7 s) | agent names/states agree with the server |
| `agents.blocked.prompt` (agent management) | **FAIL** (7.8 s) | PASS (8.0 s) | the TUI leg's answer did not reach the blocked agent — the open F-009 item (cause not isolated; it passed at 7e614847) |
| `workspace.switch.continuity` (work continuity) | PASS (12.5 s) | PASS (12.0 s) | processes/agents survive the switch |
| `client.restart.continuity` (work continuity) | PASS (4.9 s) | PASS (12.9 s) | the session survives the client restart |

**hoxay 5/6, herdr TUI 5/6** — the single functional deficit of hoxay is
the scrollback read (#638). The TUI-side failure is on the *baseline*
client and is not a hoxay deficit; it is recorded as the open F-009 item.

### 5.3 Baseline

`quality/tui-parity/baseline.json` now carries the RC measurement
(`gitSha: 4db5ece`): five tasks pass on both clients,
`terminal.scrollback.read` fails on the GUI client, and
`agents.blocked.prompt` fails on the TUI client (with the note
"the answer never reached the blocked agent"). This is the shared
cross-client standard the GPUI client is measured against.

## 6. Open items carried out of this release

- **5 s spawn→operable contract under load** (#609): unchanged. The
  residual is the Electron/Chromium spawn floor; the GPUI migration
  baseline in `docs/design/migration-policy.md` §8 is the acceptance
  criterion, not more Electron tuning.
- **scrollback 遡り** (#638): the one functional deficit against the TUI.
- **pane-ops GUI leg**: the GUI leg of the canonical pane-op sequence does
  not complete. Recorded with this run's evidence; still open.
- **F-009 (TUI-side blocked agent)**: reproduced at the RC SHA after
  passing at 7e614847. The cause (client behaviour vs harness operation)
  is still not isolated.
- **Windows leg**: not executed on this host (needs a Windows 11 machine).
- **#499 memory incident**: root cause still unidentified; the defensive
  layers ship in this release.

## 7. Windows leg

Not executed on this host. The Windows acceptance (NSIS install, Start Menu
entry name `hoxay`, upgrade from the v0.7.0 install, real-device UI checks)
requires a Windows 11 machine and stays open as the maintainer's step
before the tag is cut.

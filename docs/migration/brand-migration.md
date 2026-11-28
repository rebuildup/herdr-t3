# Brand migration plan — herdr-t3 → hoxay (issue #659)

Canonical migration plan for the v0.8.0 hoxay brand release. Decision
record: [ADR-0038](../adr/ADR-0038.md). Brand canon:
[docs/brand/README.md](../brand/README.md) (#490 / PR #491). Plugin-side
precedent: `rebuildup/hoxay-plugins` ADR-0034 (executed).

v0.7.0 formal release is the boundary. This plan covers the **name**
change only; removing the herdr dependency is the #233 GPUI program
(`docs/design/migration-policy.md`, readiness gate READY-PENDING-RC)
and continues in parallel without being blocked or delayed by branding.

## 1. Identifier inventory and fate

Audit of `release-0-8-0` @ planning time. Three layers per ADR-0038.

### Product brand — rename to hoxay

| Surface | Current | Target |
| --- | --- | --- |
| GitHub repo | `rebuildup/herdr-t3` | maintainer-selected hoxay name (approval-gated, §5) |
| `electron-builder.yml` `productName` | `herdr-t3` | `hoxay` |
| `package.json` `name` / `description` / `repository` | `herdr-t3` / herdr-t3 description / herdr-t3 URL | `hoxay` / hoxay description / new repo URL |
| Window title (`desktop/main.ts`) | `herdr-t3` | `hoxay` |
| macOS `.app` / Windows shortcut & install dir display names | derive from `productName` | `hoxay` |
| OS icons | already generated from hoxay master (`build/icon.*`, `docs/brand/icon-manifest.json`) | verify provenance at RC |
| README / AGENTS.md §1 / living docs voice | herdr-t3 | hoxay (history in ADRs/evidence unchanged) |

### Stable technical identifiers — preserve

| Identifier | Where | Why preserved |
| --- | --- | --- |
| localStorage keys `herdr-t3:*` | `src/lib/settings.ts`, `AppShell.tsx`, `contextCardStore.ts`, `rightPanelStore.ts`, `agentOrganizeStore.ts`, `theme.ts`, `detailsCardItems.ts`, `uiObserve.ts`, `toast.tsx` | persisted user settings; renaming orphans state |
| IPC channels `herdr-t3:*` | `desktop/main.ts`, `desktop/preload.cjs`, renderer callers | internal wire contract between main/preload/renderer |
| Env vars `HERDR_T3_*` | `desktop/`, `server/`, `harness/` (~20 vars: PORT, DEV_URL, PROFILE, COMMIT, MEMORY_LIMIT_MB, PLUGIN_MAX_CONCURRENT, FIXTURE, …) | dev/test/ops contract; fixtures and CI depend on them |
| oxlint namespace `herdr-t3/*` | `.oxlintrc.json`, `lint-plugin/index.ts` meta name | lint rule IDs referenced across `src/` suppressions |
| plugin IDs `rebuildup.<name>` | `plugin_call` targets, `server/plugins.ts` | wire identifiers owned by hoxay-plugins ADR-0034 |
| contract names `herdr-plugins.<name>/vN` | `docs/migration/contracts/`, pin provenance | plugin-emitted contract names; unchanged by repo rename |
| machine state `…/state/herdr/client/*` | `server/machines.ts` `stateDir()` | herdr-owned state path shared with the runtime |
| SSH control dir `~/.cache/herdr-t3/ssh` (win: `%LOCALAPPDATA%\herdr-t3\ssh`) | `server/ssh.ts` `controlDir()` | persisted ControlMaster socket dir; transient but renaming orphans live sockets for zero benefit |
| diagnostics log `herdr-t3.log` | `desktop/diagnostics.ts` | file name inside userData; tooling-stable, cosmetic only |
| Cargo crates `herdr-bridge`, `herdr-ui` | `crates/` | internal names reflecting herdr runtime coupling; revisit at native boundary |
| `appId` `com.github.rebuildup.herdr-t3` | `electron-builder.yml` | preserves NSIS/macOS upgrade identity (§4) |

### Runtime infrastructure (herdr-owned) — untouched

`herdr` binary resolution, `herdr.sock` / Windows named pipe,
`HERDR_*` env contract, pane/agent/socket APIs, plugin manifest spec.

## 2. User-data continuity (non-destructive path)

Electron derives `userData` from `productName`; renaming it without a
bridge orphans `~/Library/Application Support/herdr-t3` (macOS) /
`%APPDATA%\herdr-t3` (Windows) contents — settings, theme, sidebar,
panel state, `bridge-status.json`, `memory-history.jsonl`, logs.

**Decision (ADR-0038 §2): copy-forward migration.**

- On first launch under `productName: hoxay`, if legacy userData
  `herdr-t3` exists and `hoxay` does not, copy the directory once, then
  continue. Legacy directory is retained untouched (rollback path).
- localStorage keys are unchanged, so the copied profile works as-is;
  no key migration.
- Dev profile: `herdr-t3-dev` → `hoxay-dev` under the same rule.
- Verification: persistence-compat coverage extended to assert the
  copy-forward path; RC leg tests a real v0.7.0 → v0.8.0 upgrade on
  both OS.

Rejected alternative: pin `userData` to the legacy directory name
forever — leaks the old brand into paths and complicates the GPUI
native boundary for no user benefit.

## 3. Workstreams → issues

| # | Workstream | Depends on |
| --- | --- | --- |
| W1 | This plan + ADR-0038 (ticket PR → `release-0-8-0`) | — |
| W2 | Product surface rename sweep (productName, window title, package.json, README/AGENTS/living docs) | W1 |
| W3 | Distribution identity: userData copy-forward, artifact/bundle names, appId kept, both-OS packaged verification | W1, W2 |
| W4 | Identifier preservation audit: assert `herdr-t3:*` storage/IPC/env/oxlint namespaces intentionally unchanged; extend persistence-compat tests | W1 |
| W5 | Repo rename execution `rebuildup/herdr-t3` → `rebuildup/hoxay` (**explicit approval gate**) | W2–W4 landed; maintainer approval at execution |
| W6 | v0.8.0 RC acceptance leg: fresh install + v0.7.0 upgrade (settings/session continuity), both OS, icon provenance, #640 harness re-measurement aggregated at RC | all above |

W2–W4 are independent ticket PRs and may proceed in parallel with the
ongoing GPUI/perf work. W5 and the `release-0-8-0 -> main` merge are
explicit-approval boundaries.

## 4. Repo rename impact assessment (preparation only)

Target name decided by maintainer (2026-11-29): **`rebuildup/hoxay`**,
matching the `rebuildup/hoxay-plugins` sibling. Execution timing remains
approval-gated under #664 (recommended: after W2–W4 land, around RC
freeze).

GitHub rename guarantees (per hoxay-plugins ADR-0034 §3, re-verified for
this repo):

- Redirected: web UI, Issues/PRs/Releases/assets, `git clone/fetch/push`
  to old URL, REST API v3.
- NOT guaranteed — audit required:
  - `uses:` action pins hosted in this repo (none known; `ci.yml` /
    `release-path.yml` use external actions only — re-verify at execution).
  - Sibling repos referencing `rebuildup/herdr-t3`: pc-setup (install
    path), dotfiles, portfolio-assets, hoxay-plugins docs — each needs
    its own Issue/PR per the release-driven model.
  - Local clones: `git remote set-url` (old URL keeps working via
    redirect, but new references use only the new name).
  - Third-party stored URLs: cosmetic staleness via redirect; updated
    opportunistically.
- Policy: `rebuildup/herdr-t3` stays reserved forever; never reused.

## 5. Explicit boundaries

- Repo rename and `release-* -> main` merges require explicit maintainer
  authorization (AGENTS.md §6; org ADR-0027 release-class boundary).
- CLI name (`hxy`), wordmark, trademark/domain/package clearance stay
  in #517 — out of v0.8.0 scope.
- No plugin ID / contract / persisted-key / env / IPC / crate rename in
  this release (ADR-0038 §5).
- herdr compatibility is fully preserved; the TUI comparison verdict
  (#640) is re-measured on the v0.8.0 RC, not assumed.

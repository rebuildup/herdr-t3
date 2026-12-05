import { createHash } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";

/**
 * CPUI freeze scope gate (issue #1071, program #908 / ADR-0041).
 *
 * Enforces the 2026-12-04 #908 revision as an executable contract: while
 * L1b is awaiting re-acceptance, plugin-specific surface implementation,
 * real-data surface wiring, upper integration and interim UI must not be
 * added to the CPUI product path. The machine contract lives in
 * `docs/migration/cpui-layer-state.json` (Git-trusted base state); this
 * script inspects the base..head diff and fail-closes on any protected
 * change that is not exactly covered by an approved hunk.
 *
 * Trust model (anti-self-approval):
 *  - Approvals are only read from the *trusted base* state, never from
 *    the candidate; a candidate cannot mint, edit or replay permissions
 *    for its own diff.
 *  - Each approval binds one exact hunk digest to one base blob and to
 *    hashed canonical-source content — canonical drift stales approvals.
 *  - Layer acceptance cannot be changed by a candidate at all; it is a
 *    separately reviewed procedure against #908 evidence. Old PASS,
 *    ledger diffs and gate edits are not unfreeze grounds.
 *  - Introduced states (base has no state file) bootstrap with zero
 *    approvals and may not declare any L0–L1d layer accepted.
 *
 * Enforcement points: `.github/workflows/release-path.yml` runs THIS
 * script from the trusted base checkout on the PR's base/head SHAs;
 * `scripts/check-cpui-scope.test.ts` (wired into ci.sh) keeps the
 * validation logic itself honest, including #1071's counterexamples.
 *
 * Usage: bun scripts/check-cpui-scope.ts <trusted-base-sha> <candidate-head-sha>
 */

export const STATE_PATH = "docs/migration/cpui-layer-state.json";
const LAYERS = ["L0", "L1a", "L1b", "L1c", "L1d", "L2", "L3", "L4", "L5"] as const;
const STATUSES = ["partial", "reacceptance-required", "frozen", "accepted"];
const CATEGORIES = ["canonical-layout", "foundation", "frozen-removal"] as const;
type Category = (typeof CATEGORIES)[number];
type Evidence = { path: string; sha256: string };
type Approval = {
  path: string;
  baseBlob: string;
  hunkSha256: string;
  category: Category;
  canonical: Evidence[];
  reason: string;
};
export type LayerState = {
  schemaVersion: number;
  authority: string;
  layers: Record<string, { status: string; issue: number; evidence: Evidence[] }>;
  scopeApprovals: Approval[];
  quarantine: { issue: number; status: string; remainingSurfaces: number; preservedHeads: string[]; wipCheckpoint: string; integrationEvidence: boolean };
};
export type Change = { path: string; baseBlob: string; hunks: string[]; binary: boolean };
export const digest = (text: string) => createHash("sha256").update(text).digest("hex");
const protectedPath = (path: string) => /^(crates\/(?!herdr-ui\/)|vendor\/cpui(?:-render)?\/|spikes\/cpui\/)/.test(path)
  || /(^|\/)Cargo\.(toml|lock)$/.test(path) || path.startsWith(".cargo/")
  || (path.endsWith(".rs") && !path.startsWith("crates/herdr-ui/"));

export function validateState(state: LayerState, options: { bootstrap?: boolean } = {}): string[] {
  const errors: string[] = [];
  if (!state || typeof state !== "object" || !state.layers || typeof state.layers !== "object") return ["STATE_SCHEMA: missing layer state object"];
  if (state.schemaVersion !== 1 || state.authority !== "#908:2026-12-04") errors.push("STATE_AUTHORITY: expected #908:2026-12-04 schema 1");
  if (Object.keys(state.layers).sort().join() !== [...LAYERS].sort().join()) errors.push("STATE_LAYERS: incomplete or unknown layer inventory");
  for (const layer of LAYERS) {
    const entry = state.layers[layer];
    if (!entry || !STATUSES.includes(entry.status) || !Number.isInteger(entry.issue) || !Array.isArray(entry.evidence)) {
      errors.push(`STATE_LAYER: invalid ${layer}`);
      continue;
    }
    if (entry.status === "accepted" && entry.evidence.length === 0) errors.push(`STATE_EVIDENCE: ${layer} has no acceptance evidence`);
    if (entry.evidence.some((e) => !e.path || !/^[a-f0-9]{64}$/.test(e.sha256))) errors.push(`STATE_EVIDENCE: invalid ${layer} evidence identity`);
    const predecessors = LAYERS.slice(0, LAYERS.indexOf(layer));
    if (entry.status === "accepted" && predecessors.some((p) => state.layers[p]?.status !== "accepted")) errors.push(`STATE_DEPENDENCY: ${layer} has unaccepted prerequisites`);
    // L2+ may not even start while the L1 foundation is unaccepted
    // (#908: L2–L5 wait for L1a–L1d).
    if (LAYERS.indexOf(layer) >= LAYERS.indexOf("L2") && entry.status !== "frozen"
      && predecessors.some((p) => state.layers[p]?.status !== "accepted")) {
      errors.push(`STATE_PREMATURE: ${layer} must stay frozen until L1a-L1d are accepted`);
    }
    // A state that introduces the contract (no trusted base state) cannot
    // declare acceptance — acceptance is issued by review, never by the
    // diff that ships the state file itself.
    if (options.bootstrap && LAYERS.indexOf(layer) < LAYERS.indexOf("L2") && entry.status === "accepted") {
      errors.push(`BOOTSTRAP_ACCEPTANCE: ${layer} cannot be accepted by the state-introducing diff`);
    }
  }
  if (!Array.isArray(state.scopeApprovals)) errors.push("STATE_SCOPE: missing scope approvals");
  else for (const a of state.scopeApprovals) {
    if (!protectedPath(a.path) || !/^[a-f0-9]{40}$/.test(a.baseBlob) || !/^[a-f0-9]{64}$/.test(a.hunkSha256)
      || !CATEGORIES.includes(a.category) || !a.reason?.trim() || !a.canonical?.length
      || a.canonical.some((e) => !/^(src\/|docs\/design\/)/.test(e.path) || !/^[a-f0-9]{64}$/.test(e.sha256))) errors.push(`STATE_SCOPE: invalid approval for ${a.path}`);
  }
  if (state.quarantine?.issue !== 1006 || state.quarantine.status !== "blocked" || state.quarantine.integrationEvidence !== false) errors.push("STATE_QUARANTINE: #1006 is blocked, not integration evidence");
  if (state.quarantine && (!Array.isArray(state.quarantine.preservedHeads) || state.quarantine.preservedHeads.some((h) => !/^[a-f0-9]{40}$/.test(h)))) errors.push("STATE_QUARANTINE: preserved heads must be full commit SHAs");
  return errors;
}

export function checkChanges(trusted: LayerState, candidate: LayerState, changes: Change[], readBase: (path: string) => string, options: { bootstrap?: boolean } = {}): string[] {
  const errors = [...validateState(trusted, options), ...validateState(candidate, options)];
  if (JSON.stringify(trusted.layers) !== JSON.stringify(candidate.layers) || trusted.authority !== candidate.authority) errors.push("SELF_ACCEPTANCE: candidate cannot change layer acceptance; use an independently reviewed acceptance procedure, never scope diffs or old PASS");
  // In bootstrap mode the trusted contract does not exist yet, so no
  // approval can be trusted — every protected hunk fails closed until
  // the state file itself is accepted into the base.
  const approvals = options.bootstrap ? [] : trusted.scopeApprovals;
  for (const approval of approvals) {
    for (const evidence of approval.canonical) {
      if (digest(readBase(evidence.path)) !== evidence.sha256) errors.push(`STALE_CANONICAL: ${evidence.path}`);
    }
  }
  for (const change of changes) {
    if (!protectedPath(change.path)) continue;
    if (change.binary || !change.hunks.length) {
      errors.push(`UNCLASSIFIED: ${change.path}: binary, mode-only or empty patch`);
      continue;
    }
    for (const hunk of change.hunks) {
      const approval = approvals.find((a) => a.path === change.path && a.baseBlob === change.baseBlob && a.hunkSha256 === digest(hunk));
      if (!approval) {
        errors.push(`FROZEN_UNCLASSIFIED: ${change.path} hunk=${digest(hunk)} baseBlob=${change.baseBlob}; #908 requires accepted L0-L4 before plugin/surface/application work; canonical L1b/foundation/removal changes need independently reviewed exact-hunk scope in the base contract`);
      } else if (approval.category === "frozen-removal" && hunk.split("\n").some((line) => line.startsWith("+") && !line.startsWith("+++"))) {
        errors.push(`NOT_REMOVAL: ${change.path}`);
      }
    }
  }
  return errors;
}

function git(...args: string[]): string {
  return execFileSync("git", args, { encoding: "utf8", maxBuffer: 32 * 1024 * 1024 });
}

export function inspectChanges(base: string, head: string): Change[] {
  // PR diffs are three-dot: judge the candidate against the common
  // ancestor, so unrelated base-side advancement never enters the check.
  const mergeBase = git("merge-base", base, head).trim();
  const paths = git("diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z", mergeBase, head).split("\0").filter(Boolean);
  return paths.map((path) => {
    const patch = git("diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--unified=3", mergeBase, head, "--", path);
    const hunks = patch.split(/(?=^@@ )/m).slice(1).map((h) => h.replace(/^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/, "@@"));
    const listing = git("ls-tree", mergeBase, "--", path);
    return { path, baseBlob: listing.match(/^[0-9]+ blob ([a-f0-9]{40})\t/)?.[1] ?? "0".repeat(40), hunks, binary: /^(Binary files|GIT binary patch)/m.test(patch) };
  });
}

export function run(base: string, head: string): string[] {
  const baseSha = git("rev-parse", "--verify", `${base}^{commit}`).trim();
  const headSha = git("rev-parse", "--verify", `${head}^{commit}`).trim();
  const candidate = JSON.parse(git("show", `${headSha}:${STATE_PATH}`)) as LayerState;
  let trusted: LayerState;
  let bootstrap = false;
  // Probe quietly: a base predating the contract is the bootstrap case,
  // not an error to print.
  const baseHasState = spawnSync("git", ["cat-file", "-e", `${baseSha}:${STATE_PATH}`], { stdio: "ignore" }).status === 0;
  if (baseHasState) {
    trusted = JSON.parse(git("show", `${baseSha}:${STATE_PATH}`)) as LayerState;
  } else {
    // Bootstrap: the base predates the contract. The candidate state is
    // the only state, but its approvals are inert and it may not declare
    // acceptance (see validateState bootstrap rules) — fail closed.
    bootstrap = true;
    trusted = { ...candidate, scopeApprovals: [] };
  }
  const mergeBase = git("merge-base", baseSha, headSha).trim();
  console.log(`cpui-scope: authority=${trusted.authority} base=${baseSha} head=${headSha} mergeBase=${mergeBase}${bootstrap ? " (bootstrap: base has no state; approvals inert)" : ""}`);
  return checkChanges(trusted, candidate, inspectChanges(baseSha, headSha), (path) => git("show", `${mergeBase}:${path}`), { bootstrap });
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  if (args.length !== 2 || args.some((arg) => arg.startsWith("-"))) throw new Error("Usage: bun scripts/check-cpui-scope.ts <trusted-base-sha> <candidate-head-sha>");
  const errors = run(args[0]!, args[1]!);
  for (const error of errors) console.error(`cpui-scope: ${error}`);
  console.log(`cpui-scope: ${errors.length ? "FAIL" : "PASS"}`);
  process.exitCode = errors.length ? 1 : 0;
}

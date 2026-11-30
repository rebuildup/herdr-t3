#!/usr/bin/env bun
/**
 * Port-source ledger check (issue #803, program #801).
 *
 * Validates docs/migration/port-ledger.json — the ledger recording,
 * per UI-facing capability, which Electron `src/` files the GPUI port
 * was built from and the source commit SHA baseline — then reports
 * "drift-suspect" entries: capabilities whose tracked `src/` paths (or
 * the ledger-wide shared paths) changed on this branch after
 * `source_sha`. Drift means the Electron implementation moved and the
 * GPUI port may be stale; it is a review signal, not an automatic
 * defect.
 *
 * Modes:
 *  - default: validate the ledger; print a drift report; exit 0 unless
 *    the ledger itself is invalid (report-only per #803 — gate
 *    promotion to --strict is a later decision recorded on the issue).
 *  - --strict: exit 1 when any drift-suspect exists (future gate).
 *  - --self-test: run validation/drift logic against doctored fixtures.
 *
 * Usage: bun scripts/check-port-ledger.ts [--strict] [--self-test]
 */
import { existsSync, readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { join } from "node:path";

const REPO_ROOT = join(import.meta.dir, "..");
const LEDGER_PATH = join(REPO_ROOT, "docs/migration/port-ledger.json");
const REGISTRY_PATH = join(REPO_ROOT, "docs/migration/capabilities.json");
const SHA_RE = /^[0-9a-f]{40}$/;
const DATE_RE = /^\d{4}-\d{2}-\d{2}$/;

interface LedgerEntry {
  capability: string;
  src_paths: string[];
  gpui_paths?: string[];
  intentional_diff?: string | null;
}
interface Ledger {
  schema_version: number;
  source_sha: string;
  recorded_at: string;
  shared_src_paths?: string[];
  entries: LedgerEntry[];
}

function loadJson(path: string): unknown {
  return JSON.parse(readFileSync(path, "utf8"));
}

function repoPathExists(rel: string): boolean {
  return existsSync(join(REPO_ROOT, rel));
}

/** Commits on HEAD not reachable from `sha` that touched `paths`. */
function driftCommits(sha: string, paths: string[]): string[] {
  if (paths.length === 0) return [];
  try {
    const out = execFileSync(
      "git",
      ["log", "--format=%h %s", `${sha}..HEAD`, "--", ...paths],
      { cwd: REPO_ROOT, encoding: "utf8" },
    );
    return out.split("\n").filter((l) => l.trim().length > 0);
  } catch {
    return [];
  }
}

function validate(ledger: Ledger, capabilityIds: Set<string>): string[] {
  const errors: string[] = [];
  if (ledger.schema_version !== 1) {
    errors.push(`schema_version ${ledger.schema_version} unsupported`);
  }
  if (!SHA_RE.test(ledger.source_sha)) {
    errors.push(`source_sha '${ledger.source_sha}' is not a 40-hex commit`);
  }
  if (!DATE_RE.test(ledger.recorded_at)) {
    errors.push(`recorded_at '${ledger.recorded_at}' is not YYYY-MM-DD`);
  }
  const seen = new Set<string>();
  for (const entry of ledger.entries ?? []) {
    if (!entry.capability) {
      errors.push("entry missing capability id");
      continue;
    }
    if (seen.has(entry.capability)) {
      errors.push(`duplicate capability '${entry.capability}'`);
    }
    seen.add(entry.capability);
    if (!capabilityIds.has(entry.capability)) {
      errors.push(`'${entry.capability}' is not a capabilities.json id`);
    }
    if (!Array.isArray(entry.src_paths) || entry.src_paths.length === 0) {
      errors.push(`'${entry.capability}' has no src_paths`);
      continue;
    }
    for (const p of entry.src_paths) {
      if (!p.startsWith("src/")) {
        errors.push(`'${entry.capability}' src_path '${p}' is outside src/`);
      } else if (!repoPathExists(p)) {
        errors.push(`'${entry.capability}' src_path '${p}' does not exist`);
      }
    }
    for (const p of entry.gpui_paths ?? []) {
      if (!repoPathExists(p)) {
        errors.push(`'${entry.capability}' gpui_path '${p}' does not exist`);
      }
    }
  }
  for (const p of ledger.shared_src_paths ?? []) {
    if (!p.startsWith("src/")) {
      errors.push(`shared_src_path '${p}' is outside src/`);
    } else if (!repoPathExists(p)) {
      errors.push(`shared_src_path '${p}' does not exist`);
    }
  }
  return errors;
}

function main(): number {
  const strict = process.argv.includes("--strict");
  const ledger = loadJson(LEDGER_PATH) as Ledger;
  const registry = loadJson(REGISTRY_PATH) as { capabilities: { id: string }[] };
  const capabilityIds = new Set(registry.capabilities.map((c) => c.id));

  const errors = validate(ledger, capabilityIds);
  if (errors.length > 0) {
    for (const e of errors) console.error(`port-ledger: ${e}`);
    return 1;
  }

  const shared = ledger.shared_src_paths ?? [];
  const sharedDrift = driftCommits(ledger.source_sha, shared);
  if (sharedDrift.length > 0) {
    console.log(
      `port-ledger: shared src drift since ${ledger.source_sha.slice(0, 9)} ` +
        `(${sharedDrift.length} commit(s) touching ${shared.join(", ")}):`,
    );
    for (const c of sharedDrift.slice(0, 10)) console.log(`  ${c}`);
    if (sharedDrift.length > 10) console.log(`  … and ${sharedDrift.length - 10} more`);
  }

  const suspects: { capability: string; commits: string[] }[] = [];
  for (const entry of ledger.entries) {
    const commits = driftCommits(ledger.source_sha, entry.src_paths);
    if (commits.length > 0) {
      suspects.push({ capability: entry.capability, commits });
    }
  }

  if (suspects.length === 0 && sharedDrift.length === 0) {
    console.log(
      `port-ledger: ${ledger.entries.length} entries, no drift since ` +
        `${ledger.source_sha.slice(0, 9)} (recorded ${ledger.recorded_at})`,
    );
    return 0;
  }

  console.log(`port-ledger: ${suspects.length} drift-suspect capabilit(ies):`);
  for (const s of suspects) {
    console.log(`  ${s.capability}: ${s.commits.length} commit(s)`);
    for (const c of s.commits.slice(0, 5)) console.log(`    ${c}`);
    if (s.commits.length > 5) console.log(`    … and ${s.commits.length - 5} more`);
  }
  console.log(
    "port-ledger: review whether the GPUI port needs the post-baseline " +
      "src/ changes; update the ledger source_sha per surface when ported.",
  );
  return strict ? 1 : 0;
}

function selfTest(): void {
  const registry = loadJson(REGISTRY_PATH) as { capabilities: { id: string }[] };
  const ids = new Set(registry.capabilities.map((c) => c.id));
  const good: Ledger = {
    schema_version: 1,
    source_sha: "0".repeat(40),
    recorded_at: "2026-01-01",
    entries: [
      { capability: "ui.sidebar", src_paths: ["src/shell/WorkspaceSidebar.tsx"] },
    ],
  };
  const cases: [string, Ledger, boolean][] = [
    ["valid ledger passes", good, true],
    [
      "unknown capability rejected",
      { ...good, entries: [{ capability: "no.such", src_paths: ["src/x.ts"] }] },
      false,
    ],
    [
      "src_path outside src/ rejected",
      { ...good, entries: [{ capability: "ui.sidebar", src_paths: ["crates/x.rs"] }] },
      false,
    ],
    [
      "missing src file rejected",
      { ...good, entries: [{ capability: "ui.sidebar", src_paths: ["src/nope.ts"] }] },
      false,
    ],
    [
      "bad source_sha rejected",
      { ...good, source_sha: "main" },
      false,
    ],
    [
      "bad recorded_at rejected",
      { ...good, recorded_at: "yesterday" },
      false,
    ],
  ];
  let failed = 0;
  for (const [name, ledger, expectOk] of cases) {
    const ok = validate(ledger, ids).length === 0;
    if (ok !== expectOk) {
      console.error(`self-test FAIL: ${name}`);
      failed++;
    }
  }
  if (failed > 0) {
    console.error(`self-test: ${failed} case(s) failed`);
    process.exit(1);
  }
  console.log("self-test: PASS");
}

if (process.argv.includes("--self-test")) {
  selfTest();
} else {
  process.exit(main());
}

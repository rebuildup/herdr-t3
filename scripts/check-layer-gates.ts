#!/usr/bin/env bun
/**
 * Layer-gate ledger check (issues #1017/#1014-#1016, program #908).
 *
 * Validates docs/migration/layer-gates.md — the canonical L0–L5
 * bottom-up gate ledger from the 2026-12-03 #908 re-revision. The gate
 * is procedural (freeze upper layers until lower hold), so this check
 * guards the ledger's *structure*: required sections, per-layer
 * verdicts, and the child-issue decomposition table must stay intact.
 * It does not judge layer status — that is review + evidence work.
 *
 * Modes:
 *  - default: validate; exit 1 on structural violations.
 *  - --self-test: run the validator against doctored fixtures.
 *
 * Usage: bun scripts/check-layer-gates.ts [--self-test]
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";

const REPO_ROOT = join(import.meta.dir, "..");
const GATE_PATH = join(REPO_ROOT, "docs/migration/layer-gates.md");

/** Sections the ledger must keep — removing one silently drops a gate. */
const REQUIRED_SECTIONS = [
  "## Gate rule",
  "## L0 —",
  "## L1a —",
  "## L1b —",
  "## L1c —",
  "## L1d —",
  "## L2–L5 — frozen",
  "## Child-issue decomposition",
] as const;

/** Every L1 child gate must name its owning issue in the decomposition. */
const REQUIRED_ISSUE_REFS = ["#1014", "#1015", "#1016", "#938"] as const;

/** Verdict lines must keep an explicit verdict keyword per layer. */
const REQUIRED_VERDICTS = [
  /\*\*Verdict: established/i,
  /\*\*Verdict: PARTIAL/i,
  /\*\*Verdict: code-complete/i,
] as const;

export function validate(text: string): string[] {
  const errors: string[] = [];
  for (const section of REQUIRED_SECTIONS) {
    if (!text.includes(section)) {
      errors.push(`missing section: ${section}`);
    }
  }
  for (const ref of REQUIRED_ISSUE_REFS) {
    if (!text.includes(ref)) {
      errors.push(`missing child-issue reference: ${ref}`);
    }
  }
  const verdictCount = REQUIRED_VERDICTS.filter((re) => re.test(text)).length;
  if (verdictCount < REQUIRED_VERDICTS.length) {
    errors.push(
      `expected ${REQUIRED_VERDICTS.length} layer verdicts, found ${verdictCount}`,
    );
  }
  return errors;
}

function selfTest(): void {
  const good = readFileSync(GATE_PATH, "utf8");
  const cases: [string, string, boolean][] = [
    ["canonical ledger passes", good, true],
    [
      "empty doc fails",
      "",
      false,
    ],
    [
      "missing L1d section fails",
      good.replace("## L1d — Terminal Foundation (#938)", "## L1d removed"),
      false,
    ],
    [
      "missing issue ref fails",
      good.replaceAll("#1014", "#9999"),
      false,
    ],
    [
      "missing verdict fails",
      // Strip every layer's verdict keyword — counting patterns, not
      // sections, so a single replace would leave another layer's
      // matching verdict in place.
      good.replace(/\*\*Verdict: (established|PARTIAL|code-complete)/gi, "Verdict dropped"),
      false,
    ],
  ];
  let failed = 0;
  for (const [name, input, shouldPass] of cases) {
    const errors = validate(input);
    const ok = shouldPass ? errors.length === 0 : errors.length > 0;
    if (!ok) {
      failed++;
      console.error(`self-test FAIL: ${name} -> ${JSON.stringify(errors)}`);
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
  const errors = validate(readFileSync(GATE_PATH, "utf8"));
  if (errors.length > 0) {
    for (const e of errors) console.error(`layer-gates: ${e}`);
    process.exit(1);
  }
  console.log("layer-gates: ok");
}

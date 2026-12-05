import { describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { checkChanges, digest, validateState, type Change, type LayerState } from "./check-cpui-scope";

const canonicalPath = "src/shell/RightPanel.tsx";
const canonical = "const MIN_WIDTH = 360;";
const layoutHunk = "@@\n-const PANEL_MIN_WIDTH: f32 = 340.0;\n+const PANEL_MIN_WIDTH: f32 = 360.0;\n";
const state = (): LayerState => JSON.parse(readFileSync(join(import.meta.dir, "../docs/migration/cpui-layer-state.json"), "utf8"));
const change = (hunk: string, path = "crates/ui-cpui/src/shell.rs"): Change => ({ path, baseBlob: "a".repeat(40), hunks: [hunk], binary: false });
const approve = (base: LayerState, hunk: string, category: "canonical-layout" | "foundation" | "frozen-removal" = "canonical-layout", path = "crates/ui-cpui/src/shell.rs") => {
  base.scopeApprovals.push({ path, baseBlob: "a".repeat(40), hunkSha256: digest(hunk), category, reason: "Match the canonical right-panel minimum width", canonical: [{ path: canonicalPath, sha256: digest(canonical) }] });
};
const check = (base: LayerState, head: LayerState, changes: Change[]) => checkChanges(base, head, changes, () => canonical);

describe("CPUI freeze scope", () => {
  test("canonical state is explicit and L1b is not established", () => {
    expect(validateState(state())).toEqual([]);
    expect(state().layers.L1b?.status).toBe("reacceptance-required");
  });
  test("Secrets click-cycle surrogate is refused", () => {
    const base = state();
    expect(check(base, base, [change("@@\n+if response.clicked() { selected = (selected + 1) % environments.len(); }\n")]).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("SecretsSurface real-data wiring is refused", () => {
    const base = state();
    expect(check(base, base, [change("@@\n+SecretsSurface::new(&self.data.secrets).ui(ui, &mut self.cx);\n")]).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("independently classified canonical L1b correction passes in mixed shell file", () => {
    const base = state();
    approve(base, layoutHunk);
    expect(check(base, base, [change(layoutHunk)])).toEqual([]);
  });
  test("foundation correction and frozen removal can pass without accepting upper layers", () => {
    const base = state();
    const hunk = "@@\n-render_placeholder(ui);\n";
    approve(base, hunk, "frozen-removal");
    expect(check(base, base, [change(hunk)])).toEqual([]);
    const foundation = "@@\n-width as usize\n+width.max(0.0) as usize\n";
    approve(base, foundation, "foundation", "crates/ui-cpui/src/terminal_host.rs");
    expect(check(base, base, [change(foundation, "crates/ui-cpui/src/terminal_host.rs")])).toEqual([]);
  });
  test("classification in candidate is not self-authorization", () => {
    const base = state();
    const head = state();
    approve(head, layoutHunk);
    expect(check(base, head, [change(layoutHunk)]).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("an allowed hunk never permits another hunk or a plugin addition in the same hunk", () => {
    const base = state();
    approve(base, layoutHunk);
    expect(check(base, base, [{ ...change(layoutHunk), hunks: [layoutHunk, "@@\n+SecretsSurface::ui(ui);\n"] }]).join()).toContain("FROZEN_UNCLASSIFIED");
    expect(check(base, base, [change(`${layoutHunk}+SecretsSurface::ui(ui);\n`)]).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("a scope approval cannot be replayed on another source blob", () => {
    const base = state();
    approve(base, layoutHunk);
    expect(check(base, base, [{ ...change(layoutHunk), baseBlob: "b".repeat(40) }]).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("unknown CPUI module, vendor edits, binary and mode-only changes fail closed", () => {
    const base = state();
    for (const path of ["crates/ui-cpui/src/new_surface.rs", "vendor/cpui/src/lib.rs", "crates/ui-kit/src/lib.rs"]) {
      expect(check(base, base, [change("@@\n+anything();\n", path)]).join()).toContain("FROZEN_UNCLASSIFIED");
    }
    expect(check(base, base, [{ ...change(layoutHunk), binary: true }]).join()).toContain("UNCLASSIFIED");
    expect(check(base, base, [{ ...change(layoutHunk), hunks: [] }]).join()).toContain("UNCLASSIFIED");
  });
  test("stale source evidence is rejected even for approved hunks", () => {
    const base = state();
    approve(base, layoutHunk);
    expect(checkChanges(base, base, [change(layoutHunk)], () => "changed canonical").join()).toContain("STALE_CANONICAL");
  });
  test("ledger diffs, old PASS and fabricated acceptance do not unfreeze", () => {
    const base = state();
    const head = state();
    head.layers.L1b = { status: "accepted", issue: 1015, evidence: [{ path: "docs/migration/port-ledger.json", sha256: "b".repeat(64) }] };
    const errors = check(base, head, []);
    expect(errors.join()).toContain("SELF_ACCEPTANCE");
    expect(errors.join()).toContain("STATE_DEPENDENCY");
  });
  test("a removal label cannot authorize added implementation", () => {
    const base = state();
    approve(base, layoutHunk, "frozen-removal");
    expect(check(base, base, [change(layoutHunk)]).join()).toContain("NOT_REMOVAL");
  });
  test("non-CPUI documentation changes do not require code classification", () => {
    const base = state();
    expect(check(base, base, [change("@@\n+Documentation\n", "docs/design/app-shell.md")])).toEqual([]);
  });
  test("L2-L5 cannot leave frozen while the L1 foundation is unaccepted", () => {
    const s = state();
    s.layers.L2 = { status: "partial", issue: 908, evidence: [] };
    expect(validateState(s).join()).toContain("STATE_PREMATURE");
  });
  test("a state-introducing diff cannot declare acceptance (bootstrap)", () => {
    const s = state();
    s.layers.L0 = { status: "accepted", issue: 908, evidence: [{ path: "docs/migration/port-ledger.json", sha256: "c".repeat(64) }] };
    expect(validateState(s).join()).toEqual("");
    expect(validateState(s, { bootstrap: true }).join()).toContain("BOOTSTRAP_ACCEPTANCE");
  });
  test("bootstrap mode ignores candidate-side approvals entirely", () => {
    const base = state();
    const head = state();
    approve(head, layoutHunk);
    expect(checkChanges(base, head, [change(layoutHunk)], () => canonical, { bootstrap: true }).join()).toContain("FROZEN_UNCLASSIFIED");
  });
  test("preserved quarantine heads must be full SHAs", () => {
    const s = state();
    s.quarantine = { ...s.quarantine, preservedHeads: ["5bc3f665"] };
    expect(validateState(s).join()).toContain("STATE_QUARANTINE");
  });
});

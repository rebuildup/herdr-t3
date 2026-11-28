/**
 * Pane/tab operation equivalence leg of the herdr TUI ⇄ hoxay
 * comparison (issue #640, catalog row `pane-ops.equivalence`).
 *
 * The same logical operation sequence is driven twice against the same
 * fixture session:
 *
 *   - TUI leg: the herdr TUI inside the pty, through its real prefix
 *     bindings and naming dialogs (staged sends — a chord sent in the
 *     same write as the prefix is not reliably parsed).
 *   - GUI leg: the packaged hoxay app over CDP, through its real
 *     pointer surfaces (header buttons, the Pane actions menu, the
 *     command palette, the rename dialog / inline tab rename).
 *
 * After EVERY step both sides must reach the same server-side state,
 * and the normalized layout signature (`herdr api snapshot`, ids
 * stripped, geometry dropped) must be identical. Geometry is excluded
 * on purpose: the TUI pty is 100x30 and the app window is a different
 * size, so cell rects legitimately differ — the *tree* (split
 * directions, ratios, pane order, labels, focus, zoom) is what must
 * match.
 */
import { execFileSync } from "node:child_process";
import { clickSelector, insertText, pollUntil, type CdpClient } from "./cdp.ts";
import type { TuiDriver } from "./tui.ts";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/* ------------------------------------------------------------------ */
/* normalized layout signature                                        */
/* ------------------------------------------------------------------ */

interface RawSnapshot {
  focused_workspace_id?: string;
  focused_tab_id?: string;
  focused_pane_id?: string;
  workspaces: {
    workspace_id: string;
    label?: string | null;
    focused?: boolean;
    tab_count?: number;
    pane_count?: number;
  }[];
  tabs: {
    tab_id: string;
    workspace_id: string;
    label?: string | null;
    number?: number;
    focused?: boolean;
    pane_count?: number;
  }[];
  panes: { pane_id: string; tab_id?: string; workspace_id?: string; label?: string | null; focused?: boolean }[];
  layouts: {
    workspace_id?: string;
    tab_id: string;
    focused_pane_id?: string;
    zoomed?: boolean;
    panes: { pane_id: string; focused?: boolean }[];
    splits: { direction?: string; ratio?: number }[];
  }[];
}

export function getSnapshot(session: string): RawSnapshot {
  const out = execFileSync("herdr", ["--session", session, "api", "snapshot"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
  });
  const start = out.indexOf("{");
  if (start < 0) throw new Error(`herdr api snapshot: no JSON: ${out.slice(0, 200)}`);
  return (JSON.parse(out.slice(start)) as { result: { snapshot: RawSnapshot } }).result.snapshot;
}

export interface SigTab {
  label: string | null;
  focused: boolean;
  zoomed: boolean;
  paneCount: number;
  /** pane labels in layout reading order (null = unlabeled) */
  panes: (string | null)[];
  splits: { direction: string; ratio: number }[];
  focusedPaneIndex: number;
}

export interface SigWorkspace {
  label: string | null;
  focused: boolean;
  focusedTabIndex: number;
  tabs: SigTab[];
}

export interface LayoutSignature {
  focusedWorkspace: string | null;
  workspaces: SigWorkspace[];
}

const r3 = (n: number | undefined) => (typeof n === "number" ? Math.round(n * 1000) / 1000 : 0);

/**
 * The comparable shape of a session: everything a user would call "the
 * same layout", with every client/session-specific id removed.
 */
export function layoutSignature(snap: RawSnapshot): LayoutSignature {
  const labelByPane = new Map(snap.panes.map((p) => [p.pane_id, p.label ?? null]));
  const labelByWs = new Map(snap.workspaces.map((w) => [w.workspace_id, w.label ?? null]));
  const wsIds = [...new Set([...snap.workspaces.map((w) => w.workspace_id), ...snap.tabs.map((t) => t.workspace_id)])];

  const workspaces: SigWorkspace[] = wsIds
    .map((wsId) => {
      const wsTabs = snap.tabs
        .filter((t) => t.workspace_id === wsId)
        .sort((a, b) => (a.number ?? 0) - (b.number ?? 0));
      const focusedTabIndex = wsTabs.findIndex((t) => t.tab_id === snap.focused_tab_id);
      const tabs: SigTab[] = wsTabs.map((t) => {
        const layout = snap.layouts.find((l) => l.tab_id === t.tab_id);
        const panes = layout?.panes ?? [];
        const focusedPaneIndex = panes.findIndex((p) => p.pane_id === layout?.focused_pane_id);
        return {
          label: t.label ?? null,
          focused: t.focused === true,
          zoomed: layout?.zoomed === true,
          paneCount: t.pane_count ?? panes.length,
          panes: panes.map((p) => labelByPane.get(p.pane_id) ?? null),
          splits: (layout?.splits ?? []).map((s) => ({
            direction: s.direction ?? "?",
            ratio: r3(s.ratio),
          })),
          focusedPaneIndex: focusedPaneIndex >= 0 ? focusedPaneIndex : -1,
        };
      });
      const ws = snap.workspaces.find((w) => w.workspace_id === wsId);
      return {
        label: labelByWs.get(wsId) ?? null,
        focused: ws?.focused === true,
        focusedTabIndex,
        tabs,
      };
    })
    .sort((a, b) => String(a.label).localeCompare(String(b.label)));

  return {
    focusedWorkspace: labelByWs.get(snap.focused_workspace_id ?? "") ?? null,
    workspaces,
  };
}

/** First-difference report between two signatures, for the evidence. */
export function diffSignatures(a: LayoutSignature, b: LayoutSignature): string[] {
  const diffs: string[] = [];
  const ja = JSON.stringify(a, null, 1).split("\n");
  const jb = JSON.stringify(b, null, 1).split("\n");
  const max = Math.max(ja.length, jb.length);
  // Report the first divergent region with a little context instead of a
  // full JSON dump — enough to localize the step that diverged.
  let first = -1;
  for (let i = 0; i < max; i++) {
    if (ja[i] !== jb[i]) {
      first = i;
      break;
    }
  }
  if (first < 0) return diffs;
  diffs.push(`signatures diverge near line ${first}:`);
  for (let i = Math.max(0, first - 4); i < Math.min(max, first + 8); i++) {
    diffs.push(`  tui : ${ja[i] ?? "<eof>"}`);
    diffs.push(`  gui : ${jb[i] ?? "<eof>"}`);
  }
  return diffs;
}

/* ------------------------------------------------------------------ */
/* per-step server-state predicates                                    */
/* ------------------------------------------------------------------ */

const wsByLabel = (snap: RawSnapshot, label: string) =>
  snap.workspaces.find((w) => w.label === label);
const tabsOfWs = (snap: RawSnapshot, wsId: string) =>
  snap.tabs.filter((t) => t.workspace_id === wsId).sort((a, b) => (a.number ?? 0) - (b.number ?? 0));
const panesOfWs = (snap: RawSnapshot, wsId: string) =>
  snap.panes.filter((p) => p.workspace_id === wsId);
const activeLayout = (snap: RawSnapshot, wsId: string) => {
  const tabId = tabsOfWs(snap, wsId).find((t) => t.focused)?.tab_id ?? tabsOfWs(snap, wsId)[0]?.tab_id;
  return snap.layouts.find((l) => l.tab_id === tabId);
};

async function expectSnap(
  session: string,
  pred: (snap: RawSnapshot) => boolean,
  timeoutMs: number,
  what: string,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  let last: RawSnapshot | null = null;
  for (;;) {
    last = getSnapshot(session);
    if (pred(last)) return;
    if (Date.now() > deadline) {
      throw new Error(`postcondition not met within ${timeoutMs}ms: ${what}`);
    }
    await sleep(250);
  }
}

/* ------------------------------------------------------------------ */
/* TUI leg — staged prefix chords                                      */
/* ------------------------------------------------------------------ */

const CTRL_B = 0x02;

export class TuiOps {
  constructor(private readonly d: TuiDriver) {}

  /** Current rendered screen — used for failure evidence. */
  screenText(): string {
    return this.d.screenText();
  }

  /** ctrl+b, then the key — sent separately: a chord in one write is
   *  not reliably parsed as a binding (verified empirically). The first
   *  chord after attach/click is occasionally eaten entirely, in which
   *  case the key falls through to the focused pane and echoes — a bare
   *  screen-diff check cannot tell that apart from success, so callers
   *  that open an overlay pass `until` to prove the overlay appeared. */
  private async chord(...keys: number[]): Promise<void> {
    for (let attempt = 0; attempt < 2; attempt++) {
      await this.d.send(new Uint8Array([CTRL_B]));
      await sleep(300);
      await this.d.send(new Uint8Array(keys));
      await sleep(400);
      return;
    }
  }

  /** Send a prefix chord and wait until `until` matches the screen —
   *  retries the chord when the overlay never appears (the swallowed
   *  chord's key may have echoed inside a pane, so screen-diff alone
   *  is not proof). */
  private async chordUntil(until: RegExp, ...keys: number[]): Promise<void> {
    for (let attempt = 0; attempt < 3; attempt++) {
      const before = this.d.screenText();
      await this.chord(...keys);
      try {
        await this.d.waitForOutput(2000, () => until.test(this.d.screenText()));
        return;
      } catch {
        /* overlay never appeared — the chord was swallowed; resend */
        void before;
      }
    }
    throw new Error(`TUI overlay for chord ${keys.map((k) => k.toString(16))} never appeared`);
  }

  async splitRight() { await this.chord(0x76); }
  async splitDown() { await this.chord(0x2d); } // prefix+minus
  async focusLeft() { await this.chord(0x68); }
  async focusRight() { await this.chord(0x6c); }
  async zoom() { await this.chord(0x7a); }
  async unzoom() { await this.chord(0x7a); } // prefix+z toggles
  // prefix+x closes immediately in herdr 0.9.5 (only tab close shows a
  // confirm dialog) — a chordUntil here would resend the destructive
  // chord while waiting for a dialog that never comes.
  async closePane() { await this.chord(0x78); }
  async newTab() { await this.chordUntil(/new tab/i, 0x63); }
  async renameTab() { await this.chordUntil(/rename tab/i, 0x54); } // prefix+shift+t
  async renamePane() { await this.chordUntil(/rename pane/i, 0x50); } // prefix+shift+p
  /** prefix+shift+x closes the ACTIVE TAB silently — no dialog
   *  (verified: `confirm_close` only guards workspace close). With a
   *  single tab left it escalates to "Close workspace?" — that prompt
   *  is cancelled here so a step can never destroy the workspace; the
   *  postcondition then fails honestly. A chordUntil retry would be
   *  destructive: the first chord already closed the tab. */
  async closeTab(): Promise<void> {
    await this.chord(0x58); // prefix+shift+x
    await sleep(400);
    if (/close workspace/i.test(this.d.screenText())) {
      await this.d.send(new Uint8Array([0x1b])); // esc — never confirm
      await sleep(300);
      throw new Error("close-tab escalated to workspace close (only one tab?)");
    }
  }

  /** Goto picker: prefix+g (verified open via its "Go to" header —
   *  a swallowed chord echoes the key inside a pane instead), type the
   *  workspace label to filter, Enter to take the highlighted hit. */
  async gotoWorkspace(label: string): Promise<void> {
    await this.chordUntil(/Go to|search agents/i, 0x67);
    // '/' enters the picker's search field — bare typing does not filter.
    await this.d.sendText(`/${label}`);
    await sleep(300);
    await this.d.send(new Uint8Array([0x0d]));
    await sleep(500);
  }

  /** Naming dialogs (new tab / rename tab / rename pane) document
   *  `^c clear` — ctrl+c empties the field without closing. */
  async nameDialog(label: string): Promise<void> {
    await sleep(300); // let the naming dialog paint
    await this.d.send(new Uint8Array([0x03])); // ctrl+c — clear field
    await sleep(150);
    await this.d.sendText(label);
    await sleep(150);
    await this.d.send(new Uint8Array([0x0d]));
    await sleep(400);
  }

  /** Accept a naming dialog's pre-filled default (Enter only). */
  async acceptDialog(): Promise<void> {
    await sleep(300);
    await this.d.send(new Uint8Array([0x0d]));
    await sleep(400);
  }

  /** Some destructive bindings ask for confirmation; answer it if the
   *  screen shows one. Polls briefly — the dialog can still be painting
   *  when the triggering chord returns — and re-answers once if the
   *  first Enter did not dismiss it. */
  async confirmIfPrompted(): Promise<void> {
    const prompted = () => /confirm|sure|y\/n|close\?/i.test(this.d.screenText());
    const deadline = Date.now() + 3000;
    while (!prompted() && Date.now() < deadline) await sleep(200);
    if (!prompted()) return;
    for (let i = 0; i < 2 && prompted(); i++) {
      await this.d.send(new Uint8Array([0x0d]));
      await sleep(400);
    }
  }
}

/* ------------------------------------------------------------------ */
/* GUI leg — real pointer surfaces over CDP                            */
/* ------------------------------------------------------------------ */

export class GuiOps {
  constructor(private readonly cdp: CdpClient) {}

  /** Select a workspace through its sidebar row — the same surface a
   *  user clicks. */
  async selectWorkspace(workspaceId: string): Promise<void> {
    await clickSelector(this.cdp, `[data-sidebar-workspace="${workspaceId}"]`);
    await sleep(400);
  }

  /** Open the Pane actions overflow menu and click the item whose
   *  visible text matches `label` (exact after whitespace collapse). */
  async paneMenu(label: string): Promise<void> {
    await clickSelector(this.cdp, 'button[aria-label="Pane actions"]');
    await pollUntil(
      () =>
        this.cdp.evaluate<number>(
          `document.querySelectorAll('[role="menuitem"]').length`,
        ),
      5000,
    ).catch(() => 0);
    const count = await this.cdp.evaluate<number>(
      `document.querySelectorAll('[role="menuitem"]').length`,
    );
    if (!count) throw new Error("pane actions menu did not open");
    const ok = await this.cdp.evaluate<boolean>(
      `(() => {
        const want = ${JSON.stringify(label)};
        const items = Array.from(document.querySelectorAll('[role="menuitem"]'));
        const it = items.find((el) => (el.textContent || "").replace(/\\s+/g, " ").trim() === want
          || (el.textContent || "").replace(/\\s+/g, " ").trim().startsWith(want + " "));
        if (!it) return false;
        (it as HTMLElement).click();
        return true;
      })()`,
    );
    if (!ok) throw new Error(`pane actions menu has no item "${label}"`);
    await sleep(400);
  }

  /** Run a command-palette action by its data-palette-action id. */
  async palette(actionId: string, query: string): Promise<void> {
    // ctrl+k is accepted by the palette handler alongside cmd+k.
    for (const type of ["keyDown", "keyUp"] as const) {
      await this.cdp.send("Input.dispatchKeyEvent", {
        type,
        key: "k",
        code: "KeyK",
        windowsVirtualKeyCode: 75,
        modifiers: 2,
      });
    }
    await pollUntil(
      () => this.cdp.evaluate<boolean>(`!!document.querySelector('[data-command-palette="true"]')`),
      5000,
    );
    await insertText(this.cdp, query);
    await sleep(300);
    const ok = await this.cdp.evaluate<boolean>(
      `(() => {
        const el = document.querySelector('[data-palette-action=${JSON.stringify(actionId)}]');
        if (!el) return false;
        (el as HTMLElement).click();
        return true;
      })()`,
    );
    if (!ok) throw new Error(`palette has no action ${actionId}`);
    await sleep(400);
  }

  async splitRight() { await this.paneMenu("Split right"); }
  async splitDown() { await this.paneMenu("Split down"); }
  async focusLeft() { await this.palette("pane-focus-left", "focus pane left"); }
  async focusRight() { await this.palette("pane-focus-right", "focus pane right"); }
  async zoom() { await this.paneMenu("Zoom"); }
  async unzoom() { await this.paneMenu("Unzoom"); }
  async closePane() { await this.paneMenu("Close pane"); }
  async newTab() { await clickSelector(this.cdp, 'button[aria-label="New tab"]'); await sleep(400); }
  async closeTab() {
    // The active tab's close affordance is always visible; inactive tabs'
    // are opacity-0 but still in the DOM. The newly created tab renders
    // last, so its close button is the last match.
    const ok = await this.cdp.evaluate<boolean>(
      `(() => {
        const btns = Array.from(document.querySelectorAll('button[aria-label="Close tab"]'));
        const el = btns[btns.length - 1];
        if (!el) return false;
        (el as HTMLElement).click();
        return true;
      })()`,
    );
    if (!ok) throw new Error("no close-tab button found");
    await sleep(400);
  }

  /** Pane actions → "Rename pane" → RenameDialog: the input selects its
   *  contents on open, so insertText replaces the draft. */
  async renamePane(label: string): Promise<void> {
    await this.paneMenu("Rename pane");
    await pollUntil(
      () => this.cdp.evaluate<boolean>(`!!document.querySelector('[role="dialog"] input')`),
      5000,
    );
    await insertText(this.cdp, label);
    for (const type of ["keyDown", "keyUp"] as const) {
      await this.cdp.send("Input.dispatchKeyEvent", {
        type,
        key: "Enter",
        code: "Enter",
        windowsVirtualKeyCode: 13,
        nativeVirtualKeyCode: 36,
      });
    }
    await sleep(400);
  }

  /** Pane actions → "Rename tab" → inline rename field in the tab
   *  strip. Select the whole draft, replace it, commit with Enter. */
  async renameTab(label: string): Promise<void> {
    await this.paneMenu("Rename tab");
    await pollUntil(
      () => this.cdp.evaluate<boolean>(`!!document.querySelector('header input')`),
      5000,
    );
    await this.cdp.evaluate(
      `(() => {
        const i = document.querySelector('header input');
        if (!i) return false;
        i.focus();
        (i as HTMLInputElement).setSelectionRange(0, (i as HTMLInputElement).value.length);
        return true;
      })()`,
    );
    await insertText(this.cdp, label);
    for (const type of ["keyDown", "keyUp"] as const) {
      await this.cdp.send("Input.dispatchKeyEvent", {
        type,
        key: "Enter",
        code: "Enter",
        windowsVirtualKeyCode: 13,
        nativeVirtualKeyCode: 36,
      });
    }
    await sleep(400);
  }
}

/* ------------------------------------------------------------------ */
/* the op sequence                                                     */
/* ------------------------------------------------------------------ */

export interface OpStepResult {
  step: string;
  ok: boolean;
  error?: string;
  /** TUI screen text at failure — evidence for swallowed chords. */
  screen?: string | undefined;
}

export interface OpRunResult {
  leg: "tui" | "gui";
  steps: OpStepResult[];
  /** normalized signature after each successful step (index = step) */
  signatures: (LayoutSignature | null)[];
  completed: boolean;
  failedAt?: string;
}

type Ctx = { uiAId: string };
type Expect = (snap: RawSnapshot, ctx: Ctx, prev: RawSnapshot) => boolean;

const focusedPaneOf = (snap: RawSnapshot, wsId: string) =>
  activeLayout(snap, wsId)?.focused_pane_id ?? null;
const paneCountOf = (snap: RawSnapshot, wsId: string) => panesOfWs(snap, wsId).length;
const tabCountOf = (snap: RawSnapshot, wsId: string) => tabsOfWs(snap, wsId).length;

interface OpStep {
  id: string;
  tui: (t: TuiOps) => Promise<void>;
  gui: (g: GuiOps, ctx: Ctx) => Promise<void>;
  expect: Expect;
}

/**
 * The canonical pane/tab op sequence both legs must reproduce. Every
 * step has a server-side postcondition so a silently-swallowed key or
 * click fails the leg instead of corrupting the comparison.
 */
export const OP_STEPS: OpStep[] = [
  {
    id: "focus-ui-a",
    tui: (t) => t.gotoWorkspace("ui-a"),
    gui: (g, ctx) => g.selectWorkspace(ctx.uiAId),
    expect: (snap, ctx) => snap.focused_workspace_id === ctx.uiAId,
  },
  {
    id: "split-right",
    tui: (t) => t.splitRight(),
    gui: (g) => g.splitRight(),
    expect: (snap, ctx) => paneCountOf(snap, ctx.uiAId) === 2,
  },
  {
    id: "split-down",
    tui: (t) => t.splitDown(),
    gui: (g) => g.splitDown(),
    expect: (snap, ctx) => paneCountOf(snap, ctx.uiAId) === 3,
  },
  {
    id: "focus-left",
    tui: (t) => t.focusLeft(),
    gui: (g) => g.focusLeft(),
    expect: (snap, ctx, prev) =>
      focusedPaneOf(snap, ctx.uiAId) !== null &&
      focusedPaneOf(snap, ctx.uiAId) !== focusedPaneOf(prev, ctx.uiAId),
  },
  {
    id: "zoom",
    tui: (t) => t.zoom(),
    gui: (g) => g.zoom(),
    expect: (snap, ctx) => activeLayout(snap, ctx.uiAId)?.zoomed === true,
  },
  {
    id: "rename-pane",
    tui: async (t) => {
      await t.renamePane();
      await t.nameDialog("parity-pane");
    },
    gui: (g) => g.renamePane("parity-pane"),
    expect: (snap) => snap.panes.some((p) => p.label === "parity-pane"),
  },
  {
    id: "unzoom",
    tui: (t) => t.unzoom(),
    gui: (g) => g.unzoom(),
    expect: (snap, ctx) => activeLayout(snap, ctx.uiAId)?.zoomed === false,
  },
  {
    id: "focus-right",
    tui: (t) => t.focusRight(),
    gui: (g) => g.focusRight(),
    expect: (snap, ctx, prev) =>
      focusedPaneOf(snap, ctx.uiAId) !== null &&
      focusedPaneOf(snap, ctx.uiAId) !== focusedPaneOf(prev, ctx.uiAId),
  },
  {
    id: "close-pane",
    tui: async (t) => {
      await t.closePane();
      await t.confirmIfPrompted();
    },
    gui: (g) => g.closePane(),
    expect: (snap, ctx) => paneCountOf(snap, ctx.uiAId) === 2,
  },
  {
    id: "new-tab",
    tui: async (t) => {
      await t.newTab();
      await t.acceptDialog();
    },
    gui: (g) => g.newTab(),
    expect: (snap, ctx) => {
      const tabs = tabsOfWs(snap, ctx.uiAId);
      return tabs.length === 2 && tabs.some((t) => t.focused);
    },
  },
  {
    id: "rename-tab",
    tui: async (t) => {
      await t.renameTab();
      await t.nameDialog("parity-tab");
    },
    gui: (g) => g.renameTab("parity-tab"),
    expect: (snap, ctx) =>
      tabsOfWs(snap, ctx.uiAId).some((t) => t.focused && t.label === "parity-tab"),
  },
  {
    id: "close-tab",
    tui: async (t) => {
      await t.closeTab();
      await t.confirmIfPrompted();
    },
    gui: (g) => g.closeTab(),
    expect: (snap, ctx) => tabCountOf(snap, ctx.uiAId) === 1,
  },
];

const STEP_TIMEOUT_MS = 10_000;

/**
 * Run the whole op sequence on one leg. Stops at the first step whose
 * postcondition is not met — continuing would compare garbage.
 */
export async function runOps(
  session: string,
  uiAId: string,
  leg: "tui" | "gui",
  tui: TuiOps | null,
  gui: GuiOps | null,
): Promise<OpRunResult> {
  const ctx: Ctx = { uiAId };
  const steps: OpStepResult[] = [];
  const signatures: (LayoutSignature | null)[] = [];
  let prev = getSnapshot(session);

  for (const step of OP_STEPS) {
    try {
      if (leg === "tui") {
        if (!tui) throw new Error("no TUI driver");
        await step.tui(tui);
      } else {
        if (!gui) throw new Error("no GUI driver");
        await step.gui(gui, ctx);
      }
      await expectSnap(session, (snap) => step.expect(snap, ctx, prev), STEP_TIMEOUT_MS, step.id);
      const snap = getSnapshot(session);
      signatures.push(layoutSignature(snap));
      steps.push({ step: step.id, ok: true });
      prev = snap;
    } catch (e) {
      const screen = leg === "tui" && tui ? tui.screenText() : undefined;
      steps.push({ step: step.id, ok: false, error: (e as Error).message, screen });
      return { leg, steps, signatures, completed: false, failedAt: step.id };
    }
  }
  return { leg, steps, signatures, completed: true };
}

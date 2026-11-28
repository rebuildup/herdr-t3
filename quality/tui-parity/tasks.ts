/**
 * The workload corpus of the herdr TUI ⇄ hoxay comparison (issue #640).
 *
 * Every task is a *development situation*, not a method call: edit a
 * file in a real editor, read back through the scrollback, watch several
 * agents, answer a blocked agent, move between workspaces, restart the
 * client. Both clients must reach the same observable outcome; the
 * interaction itself is written per client because a pty-driven TUI and
 * a Chromium-rendered GUI genuinely differ.
 *
 * What the corpus deliberately does NOT do:
 *
 *   - count RPC methods or key bindings (the previous version did; that
 *     describes the implementation, not the experience),
 *   - assert on the client's own rendering as proof of state. The
 *     server is the source of truth; a client that renders a lie fails
 *     even when its own screen looks right (AGENTS.md §3).
 *
 * Assertion channels differ per side on purpose and are recorded in the
 * evidence, so a reader can see *what* was observed, not just that
 * something passed.
 */
import { mkdirSync } from "node:fs";
import { join } from "node:path";
import {
  focusPaneGui,
  guiText,
  pressChar,
  pressKey,
  wheelUpGui,
  wheelUpTui,
  type WorkflowCtx,
  type WorkflowTask,
} from "./lib/workflow.ts";
import { TuiDriver } from "./lib/tui.ts";
import { terminalSelector } from "./lib/hoxay.ts";
import { visibleBox } from "./lib/cdp.ts";

/* ------------------------------------------------------------------ */
/* fixture                                                             */
/* ------------------------------------------------------------------ */

export interface WorkflowFixture {
  tmpDir: string;
  editFile: string;
  /** workspace key → pane ids */
  panes: Record<string, string>;
  /** workspace key → the label the client shows */
  labels: Record<string, string>;
  /** workspace key → workspace id */
  workspaces: Record<string, string>;
  agents: { label: string; state: string; paneId: string; awaiting: boolean }[];
}

const CTRL_B = 0x02;

/**
 * Build the session both legs see: an editor pane, a scrollback pane
 * and a three-agent workspace. Runs **before** the client attaches —
 * a pane the client owns cannot be driven with `pane run` afterwards.
 */
export async function seedWorkflowFixture(ctx: WorkflowCtx): Promise<WorkflowFixture> {
  const tmpDir = join(ctx.tmpDir, `fixture-${Date.now()}`);
  mkdirSync(tmpDir, { recursive: true });
  const editFile = join(tmpDir, "target.txt");
  // A herdr session is persistent and its agent names are global, so a
  // re-run must not reuse labels: the goto picker would offer the
  // previous run's workspace first, and `agent start` would refuse the
  // name outright.
  const runId = Date.now().toString(36).slice(-5);
  const labels = {
    "wf-edit": `wf-edit-${runId}`,
    "wf-scroll": `wf-scroll-${runId}`,
    "wf-agents": `wf-agents-${runId}`,
  };

  // A workspace with one pane each; the tab/pane ids come back from the
  // server, never from a guess.
  const editWs = ctx.herdrJson<{ result?: { workspace?: { workspace_id?: string } } }>([
    "workspace",
    "create",
    "--label",
    labels["wf-edit"],
  ]);
  const editWorkspaceId = editWs.result?.workspace?.workspace_id ?? "";

  const scrollWs = ctx.herdrJson<{ result?: { workspace?: { workspace_id?: string } } }>([
    "workspace",
    "create",
    "--label",
    labels["wf-scroll"],
  ]);
  const scrollWorkspaceId = scrollWs.result?.workspace?.workspace_id ?? "";

  const agentsWs = ctx.herdrJson<{ result?: { workspace?: { workspace_id?: string } } }>([
    "workspace",
    "create",
    "--label",
    labels["wf-agents"],
  ]);
  const agentsWorkspaceId = agentsWs.result?.workspace?.workspace_id ?? "";

  const panes: Record<string, string> = {};
  const paneOf = (workspaceId: string): string => {
    const listed = ctx.herdrJson<{
      result?: { panes?: { pane_id?: string; workspace_id?: string }[] };
    }>(["pane", "list", "--workspace", workspaceId]);
    const pane = (listed.result?.panes ?? []).find((p) => p.workspace_id === workspaceId);
    return pane?.pane_id ?? "";
  };

  panes["wf-edit"] = paneOf(editWorkspaceId);
  panes["wf-scroll"] = paneOf(scrollWorkspaceId);
  panes["wf-agents"] = paneOf(agentsWorkspaceId);

  // Two more panes in the agent workspace, so the agents live in a
  // multi-pane layout like a real session.
  for (const direction of ["right", "down"] as const) {
    ctx.herdr(["pane", "split", panes["wf-agents"], "--direction", direction]);
  }
  const agentPanes = ctx.herdrJson<{
    result?: { panes?: { pane_id?: string; workspace_id?: string }[] };
  }>(["pane", "list", "--workspace", agentsWorkspaceId]);
  const ordered = (agentPanes.result?.panes ?? [])
    .filter((p) => p.workspace_id === agentsWorkspaceId)
    .map((p) => p.pane_id ?? "")
    .filter(Boolean);
  panes["wf-agents-2"] = ordered[1] ?? "";
  panes["wf-agents-3"] = ordered[2] ?? "";

  // Real content: the editor pane runs Neovim on a seeded file (the
  // editor task drives it through the client), and the scrollback pane
  // produces numbered rows with a marker at the TOP of the buffer.
  ctx.herdr([
    "pane",
    "run",
    panes["wf-edit"],
    `sh -c 'printf "seed\\n" > ${editFile}; exec nvim -u NONE ${editFile}'`,
  ]);
  // Neovim asks the pane's pty for the background colour; a herdr pane
  // does not answer that query, so nvim starts with a warning and waits
  // for a keypress. The fixture clears it before the client attaches,
  // so both clients meet the same editor.
  await new Promise((r) => setTimeout(r, 2500));
  ctx.herdr(["pane", "send-keys", panes["wf-edit"], "Enter"]);
  ctx.herdr([
    "pane",
    "run",
    panes["wf-scroll"],
    `sh -c 'echo TOP-MARKER; i=1; while [ $i -le 800 ]; do echo SCROLL-$i; i=$((i+1)); done'`,
  ]);

  // Real agents, started through herdr's own entry point
  // (`herdr agent start`). A hand-written `pane report-agent` is *not*
  // enough: the server accepts the report and then surfaces no agent at
  // all, so the clients would be compared against an empty agent list.
  // These agents are real CLI processes in real panes — they start,
  // reach a question and wait, which is exactly the multi-agent
  // situation the comparison is about.
  const agentPlan = [
    { name: `alpha-${runId}`, kind: "claude", paneId: panes["wf-agents"] },
    { name: `beta-${runId}`, kind: "claude", paneId: panes["wf-agents-2"] },
    { name: `gamma-${runId}`, kind: "codex", paneId: panes["wf-agents-3"] },
  ];
  const agents: { label: string; state: string; paneId: string; awaiting: boolean }[] = [];
  for (const plan of agentPlan) {
    if (!plan.paneId) continue;
    try {
      ctx.herdr([
        "agent",
        "start",
        plan.name,
        "--kind",
        plan.kind,
        "--pane",
        plan.paneId,
        "--timeout",
        "45000",
      ]);
    } catch (e) {
      ctx.log(`agent start ${plan.name} failed: ${(e as Error).message}`);
      continue;
    }
    const listed = ctx.herdrJson<{
      result?: { agents?: { name?: string; agent_status?: string; pane_id?: string }[] };
    }>(["agent", "list"]);
    const found = (listed.result?.agents ?? []).find((a) => a.pane_id === plan.paneId);
    if (!found) {
      // The agent process started but the server does not know it as an
      // agent (detection depends on the agent's own integration). It is
      // not part of the comparison: no client can show what the server
      // does not report.
      ctx.log(`agent ${plan.name} is not reported by the server — excluded from the corpus`);
      continue;
    }
    // The server's state is not the only signal: a CLI that asks a
    // question is waiting even while the server still calls it idle.
    // The question takes a moment to appear, so the pane is polled.
    let awaiting = false;
    const waitingBy = Date.now() + 25_000;
    for (;;) {
      const paneTail = ctx.herdr([
        "pane",
        "read",
        plan.paneId,
        "--source",
        "recent",
        "--lines",
        "60",
      ]);
      awaiting = /Quick safety check|trust this folder|Welcome to|Sign in|Log in/i.test(paneTail);
      if (awaiting || Date.now() > waitingBy) break;
      await new Promise((r) => setTimeout(r, 700));
    }
    agents.push({
      label: found.name ?? plan.name,
      state: found.agent_status ?? "unknown",
      paneId: plan.paneId,
      awaiting,
    });
  }

  // Let the shells settle before a client attaches.
  await new Promise((r) => setTimeout(r, 1500));

  return {
    tmpDir,
    editFile,
    panes,
    labels,
    workspaces: {
      "wf-edit": editWorkspaceId,
      "wf-scroll": scrollWorkspaceId,
      "wf-agents": agentsWorkspaceId,
    },
    agents,
  };
}

/* ------------------------------------------------------------------ */
/* shared helpers                                                      */
/* ------------------------------------------------------------------ */

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The pane the herdr server currently considers focused. */
function focusedPane(ctx: WorkflowCtx): string {
  try {
    // `pane current` answers "pane_not_found" while no client owns the
    // focus; the pane list carries the same information as `focused`.
    const out = ctx.herdrJson<{
      result?: { panes?: { pane_id?: string; focused?: boolean }[] };
    }>(["pane", "list"]);
    const focused = (out.result?.panes ?? []).find((p) => p.focused === true);
    return focused?.pane_id ?? "";
  } catch {
    return "";
  }
}

/** Send a prefix chord to the TUI, staged: ctrl+b and the key go in
 *  separate writes — a chord inside one write is not reliably parsed
 *  as a binding (verified empirically against herdr 0.9.5). The chord
 *  is retried once when the screen does not change: the first chord
 *  after attach/click is occasionally swallowed whole. */
async function tuiChord(tui: TuiDriver, ...keys: number[]): Promise<void> {
  for (let attempt = 0; attempt < 2; attempt++) {
    const before = tui.screenText();
    await tui.send(new Uint8Array([CTRL_B]));
    await sleep(300);
    await tui.send(new Uint8Array(keys));
    try {
      await tui.waitForOutput(1500, () => tui.screenText() !== before);
      await sleep(300);
      return;
    } catch {
      /* swallowed chord — retry once */
    }
  }
  await sleep(300);
}

/**
 * Focus a pane from the TUI side by cycling the focus until it lands.
 *
 * The cycle is judged by the server's focused pane, not by the screen:
 * a prefix chord that the client swallows would look like a successful
 * key press on the screen, but the focus did not move.
 */
async function focusPaneTui(ctx: WorkflowCtx, paneId: string): Promise<void> {
  const tui = ctx.tui;
  if (!tui) throw new Error("tui driver missing");
  await tui.clickPane();
  await sleep(400);
  const directions: number[][] = [
    [0x68], // prefix+h (left)
    [0x6a], // prefix+j (down)
    [0x6b], // prefix+k (up)
    [0x6c], // prefix+l (right)
  ];
  for (const direction of directions) {
    for (let attempt = 0; attempt < 3; attempt++) {
      if (focusedPane(ctx) === paneId) return;
      const before = focusedPane(ctx);
      await tui.send(new Uint8Array([CTRL_B]));
      await sleep(350);
      await tui.send(new Uint8Array(direction));
      await sleep(500);
      if (focusedPane(ctx) !== before) break;
    }
    if (focusedPane(ctx) === paneId) return;
  }
  if (focusedPane(ctx) !== paneId) {
    throw new Error(`tui could not focus pane ${paneId} (focused=${focusedPane(ctx)})`);
  }
}

/**
 * Switch the TUI to a workspace through the goto dialog.
 *
 * Two things have to be *proven*, not assumed:
 *
 *   - the picker is open. The first prefix chord after attaching is
 *     swallowed by the client and its action key leaks into the focused
 *     pane (`g` ends up in the shell), so a screen-change check is not
 *     enough — the picker text is the proof.
 *   - the switch happened. The server knows which pane the client
 *     focuses; the workspace's pane has to be the focused one.
 */
async function gotoWorkspaceTui(ctx: WorkflowCtx, label: string, workspaceId: string): Promise<void> {
  const focused = await gotoTuiQuery(ctx, label, (paneId) =>
    paneInWorkspace(ctx, paneId, workspaceId),
  );
  if (!focused || !paneInWorkspace(ctx, focused, workspaceId)) {
    throw new Error(`the TUI did not switch to ${label} (focused=${focused})`);
  }
}

/**
 * Open the TUI's "Go to" picker and search for `query`.
 *
 * The picker searches agents *and* terminals, so the same interaction
 * reaches a workspace and an agent — which is what a user does to
 * answer an agent. The result is proven by the server's focused pane:
 * the picker's own screen is not proof that a jump happened.
 */
async function gotoTuiQuery(
  ctx: WorkflowCtx,
  query: string,
  arrived?: (focusedPaneId: string) => boolean,
): Promise<string> {
  const tui = ctx.tui;
  if (!tui) throw new Error("tui driver missing");
  const before = focusedPane(ctx);
  let opened = false;
  for (let attempt = 0; attempt < 8 && !opened; attempt++) {
    // A chord that the client swallows leaves the action key in the
    // pane. Clearing the pane's input line first keeps the leftover
    // from being typed into the editor the next task drives.
    if (attempt > 0) {
      await tui.send(new Uint8Array([0x1b]));
      await sleep(150);
    }
    await tui.send(new Uint8Array([CTRL_B]));
    await sleep(400);
    await tui.send(new Uint8Array([0x67])); // prefix+g
    await sleep(800);
    opened = /Go to|search agents/i.test(tui.screenText());
  }
  if (!opened) throw new Error("the TUI goto picker never opened");
  // '/' enters the picker's search field — bare typing does not filter.
  await tui.sendText(`/${query}`);
  await sleep(600);
  await tui.send(new Uint8Array([0x0d])); // Enter
  // The jump is confirmed by the server with a bounded wait: the focus
  // event travels through the attach stream, and a loaded host can take
  // seconds to deliver it.
  const deadline = Date.now() + 8000;
  for (;;) {
    const focused = focusedPane(ctx);
    if (focused && (arrived ? arrived(focused) : focused !== before)) return focused;
    if (Date.now() > deadline) {
      throw new Error(`the TUI did not jump to ${query} (focused=${focused})`);
    }
    await sleep(300);
  }
}

/** The agent that is waiting for an answer, if there is one. */
function awaitingAgent(deps: TaskDeps): { label: string; paneId: string } | null {
  const waiting = deps.fixture.agents.find((a) => a.awaiting);
  if (waiting) return { label: waiting.label, paneId: waiting.paneId };
  const blocked = deps.fixture.agents.find((a) => a.state === "blocked");
  return blocked ? { label: blocked.label, paneId: blocked.paneId } : null;
}

function paneInWorkspace(ctx: WorkflowCtx, paneId: string, workspaceId: string): boolean {
  try {
    const listed = ctx.herdrJson<{
      result?: { panes?: { pane_id?: string; workspace_id?: string }[] };
    }>(["pane", "list"]);
    return (listed.result?.panes ?? []).some(
      (p) => p.pane_id === paneId && p.workspace_id === workspaceId,
    );
  } catch {
    return false;
  }
}


/**
 * Open a workspace in the GUI and wait for its pane to be mounted.
 *
 * The GUI renders the selected workspace only, so a pane of another
 * workspace is simply not in the DOM — clicking it is impossible, not
 * merely slow.
 */
async function openWorkspaceGui(ctx: WorkflowCtx, label: string, paneId: string): Promise<void> {
  const cdp = ctx.gui;
  if (!cdp) throw new Error("gui driver missing");
  const deadline = Date.now() + 20_000;
  for (;;) {
    if (await visibleBox(cdp, terminalSelector(paneId))) return;
    if (Date.now() > deadline) {
      throw new Error(`the pane ${paneId} of ${label} never appeared in the GUI`);
    }
    await clickByText(cdp, label);
    await sleep(600);
  }
}

/**
 * Click an element whose visible text matches, in the GUI.
 *
 * The app does not put a test id on the workspace rows, so the element
 * is found by its text. The *leaf-most* element carrying the text is
 * clicked: the row's own handler then runs through the bubbling, and
 * clicking a container would not.
 */
async function clickByText(cdp: Parameters<typeof guiText>[0], text: string): Promise<boolean> {
  const clicked = await cdp.evaluate<boolean>(
    `(() => {
      const wanted = ${JSON.stringify(text)};
      const visible = (el) => {
        const rect = el.getBoundingClientRect();
        return rect.width > 0 && rect.height > 0;
      };
      const carries = (el) => {
        const label = (el.innerText || el.textContent || '').trim();
        return label.length > 0 && label.length <= 120 && label.includes(wanted);
      };
      const candidates = Array.from(document.querySelectorAll('*')).filter(
        (el) => visible(el) && carries(el),
      );
      if (candidates.length === 0) return false;
      const leaf = candidates.find(
        (el) => !Array.from(el.children).some((child) => carries(child)),
      );
      const match = leaf ?? candidates[0];
      match.click();
      return true;
    })()`,
  );
  return clicked;
}

/* ------------------------------------------------------------------ */
/* tasks                                                               */
/* ------------------------------------------------------------------ */

export interface TaskDeps {
  fixture: WorkflowFixture;
}

/**
 * Edit and save a file with a real TUI editor through the client.
 * This is the terminal-compatibility core: a full-screen application
 * (Neovim) has to render, receive Escape, and receive `:wq`.
 */
export function editorRoundTripTask(deps: TaskDeps): WorkflowTask {
  const text = "hello-from-client";
  return {
    id: "terminal.editor.roundtrip",
    dimension: "terminal-compatibility",
    title: "Edit and save a file with Neovim through the client",
    deadlineMs: 45_000,
    async act(side, ctx) {
      const paneId = deps.fixture.panes["wf-edit"];
      if (!paneId) throw new Error("editor pane missing");
      if (side === "tui") {
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-edit"] ?? "wf-edit", deps.fixture.workspaces["wf-edit"] ?? "");
        await focusPaneTui(ctx, paneId);
        // Readiness is proven through the server's own pane read: the
        // TUI viewport shows the top of the terminal, and nvim's status
        // line (with the file name) sits below it.
        const readyBy = Date.now() + 15_000;
        for (;;) {
          const tail = ctx.herdr(["pane", "read", paneId, "--source", "recent", "--lines", "10"]);
          if (tail.includes("target.txt")) break;
          if (Date.now() > readyBy) throw new Error("nvim never became ready in the pane");
          await sleep(300);
        }
        await ctx.tui!.send(new Uint8Array([0x69])); // i — insert mode
        await sleep(150);
        await ctx.tui!.sendText(text);
        await sleep(150);
        await ctx.tui!.send(new Uint8Array([0x1b])); // Escape
        await sleep(150);
        await ctx.tui!.sendText(":wq");
        await sleep(150);
        await ctx.tui!.send(new Uint8Array([0x0d]));
      } else {
        await openWorkspaceGui(ctx, deps.fixture.labels["wf-edit"] ?? "wf-edit", paneId);
        await focusPaneGui(ctx.gui!, terminalSelector(paneId));
        // Neovim renders into a canvas — the screen is not readable from
        // the DOM, so readiness is proven through the server's own pane
        // read (the attach stream is the truth, AGENTS.md §3).
        const deadline = Date.now() + 15_000;
        for (;;) {
          const tail = ctx.herdr(["pane", "read", paneId, "--source", "recent", "--lines", "10"]);
          if (tail.includes("target.txt")) break;
          if (Date.now() > deadline) throw new Error("nvim never became ready in the pane");
          await sleep(300);
        }
        await pressChar(ctx.gui!, "i");
        await sleep(150);
        await ctx.gui!.send("Input.insertText", { text });
        await sleep(150);
        await pressKey(ctx.gui!, "Escape");
        await sleep(150);
        await ctx.gui!.send("Input.insertText", { text: ":wq" });
        await sleep(150);
        await pressKey(ctx.gui!, "Enter");
      }
      await sleep(2500);
    },
    async verify(side, ctx) {
      const content = ctx.readFile(deps.fixture.editFile);
      const wrote = content.includes(text);
      const screen =
        side === "tui" ? ctx.tui!.screenText().slice(0, 400) : (await guiText(ctx.gui!)).slice(0, 400);
      return {
        pass: wrote,
        failure: wrote ? undefined : "the edited text never reached the file on disk",
        detail: { fileContent: content, screen },
      };
    },
  };
}

/**
 * Read back through the scrollback. The TUI shows the text; the GUI
 * renders the terminal into a canvas, so the GUI is judged by the
 * scroll offset it reports plus the scrollback the server holds.
 */
export function scrollbackReadTask(deps: TaskDeps): WorkflowTask {
  return {
    id: "terminal.scrollback.read",
    dimension: "information-visibility",
    title: "Scroll back through a long output and read earlier rows",
    deadlineMs: 30_000,
    async act(side, ctx) {
      const paneId = deps.fixture.panes["wf-scroll"];
      if (!paneId) throw new Error("scroll pane missing");
      if (side === "tui") {
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-scroll"] ?? "wf-scroll", deps.fixture.workspaces["wf-scroll"] ?? "");
        await focusPaneTui(ctx, paneId);
        await sleep(400);
        // Enough wheel ticks to move well past 100 rows of scrollback —
        // the verify threshold is "the viewport left the bottom".
        await wheelUpTui(ctx.tui!, 3, 60);
      } else {
        await openWorkspaceGui(ctx, deps.fixture.labels["wf-scroll"] ?? "wf-scroll", paneId);
        await focusPaneGui(ctx.gui!, terminalSelector(paneId));
        await wheelUpGui(ctx.gui!, terminalSelector(paneId), 10, 12);
        await sleep(600);
      }
    },
    async verify(side, ctx) {
      if (side === "tui") {
        const screen = ctx.tui!.screenText();
        const rows = [...screen.matchAll(/SCROLL-(\d+)/g)].map((m) => Number(m[1]));
        if (rows.length === 0) {
          return { pass: false, failure: "no scrollback rows visible in the TUI", detail: { screen } };
        }
        const min = Math.min(...rows);
        const topMarker = screen.includes("TOP-MARKER");
        // The bottom of the buffer is row 800; a viewport that still
        // starts at 799+ did not scroll back at all.
        const scrolled = min < 700 || topMarker;
        return {
          pass: scrolled,
          failure: scrolled ? undefined : `the viewport never moved back (lowest visible row ${min})`,
          detail: { minVisibleRow: min, topMarker, rows: rows.length },
        };
      }
      const state = await ctx.gui!.evaluate<{ terminals: Record<string, number> }>(
        "window.__herdrT3Ui.observe()",
      );
      const offsets = Object.values(state.terminals ?? {});
      const scrolled = offsets.some((offset) => offset > 0);
      const server = ctx.herdr([
        "pane",
        "read",
        deps.fixture.panes["wf-scroll"] ?? "",
        "--lines",
        "5",
      ]);
      return {
        pass: scrolled && server.includes("SCROLL-"),
        failure: scrolled
          ? server.includes("SCROLL-")
            ? undefined
            : "the pane has no scrollback to read"
          : "the terminal never reported a scroll offset",
        detail: { offsets, serverHead: server.slice(0, 200) },
      };
    },
  };
}

/**
 * Several agents at once: the user must see who is working, who is
 * blocked and who is idle without opening another tool.
 */
export function agentVisibilityTask(deps: TaskDeps): WorkflowTask {
  return {
    id: "agents.visibility",
    dimension: "agent-management",
    title: "See every agent and its state at a glance",
    deadlineMs: 30_000,
    async act(side, ctx) {
      if (side === "tui") {
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-agents"] ?? "wf-agents", deps.fixture.workspaces["wf-agents"] ?? "");
      } else {
        await clickByText(ctx.gui!, deps.fixture.labels["wf-agents"] ?? "wf-agents");
        // The Agents region is a set of collapsible shelves (issue #211):
        // Attention defaults expanded, every other section collapsed —
        // an idle agent's name is behind a shelf a user opens with one
        // click. Expand every collapsed shelf the way a user would
        // before judging visibility; the Attention shelf (blocked
        // agents) is already open.
        await ctx.gui!.evaluate<boolean>(
          `(() => {
            const labels = ${JSON.stringify(["Attention", "Working", "Done", "Idle", "Snoozed", "Settled"])};
            let clicked = 0;
            for (const b of Array.from(document.querySelectorAll('button[aria-expanded="false"]'))) {
              const first = ((b.innerText || b.textContent || '').trim().split('\\n')[0] || '').trim();
              if (labels.includes(first)) { b.click(); clicked++; }
            }
            return clicked >= 0;
          })()`,
        );
        await sleep(800);
      }
    },
    async verify(side, ctx) {
      const labels = deps.fixture.agents.map((a) => a.label);
      // The agent list is filled from the snapshot, so the client needs
      // a moment to render it. Waiting for the labels is the check
      // itself — a client that never shows them fails on the deadline.
      let text = "";
      const visibleBy = Date.now() + 12_000;
      for (;;) {
        text = side === "tui" ? ctx.tui!.screenText() : await guiText(ctx.gui!);
        if (labels.every((label) => text.includes(label))) break;
        if (Date.now() > visibleBy) break;
        await sleep(400);
      }
      const missing = labels.filter((label) => !text.includes(label));
      const states = ["working", "blocked", "idle"].filter((state) =>
        text.toLowerCase().includes(state),
      );
      // The server must agree with what the client shows, otherwise the
      // client is displaying stale or invented state.
      const listed = ctx.herdr(["agent", "list"]);
      const serverHasAll = labels.every((label) => listed.includes(label));
      return {
        pass: missing.length === 0 && serverHasAll,
        failure:
          missing.length > 0
            ? `agents not visible in the client: ${missing.join(", ")}`
            : serverHasAll
              ? undefined
              : "the server does not list the reported agents",
        detail: {
          missing,
          visibleStates: states,
          screenSample: text.slice(0, 1200),
          serverSample: listed.slice(0, 800),
        },
      };
    },
  };
}

/**
 * Answer a blocked agent. The agent is a real CLI waiting for an answer
 * in its own terminal, so the user action is the same on both sides:
 * focus the agent's pane and answer the question that is on screen.
 *
 * The dedicated message dialog is a *different* path and is covered by
 * the exploratory review, not here — this task asks the question a day
 * of work actually asks: can I answer the agent from the client I am
 * looking at?
 */
export function agentPromptTask(deps: TaskDeps): WorkflowTask {
  const answer = "Yes, I trust this folder";
  return {
    id: "agents.blocked.prompt",
    dimension: "agent-management",
    title: "Answer an agent that is blocked and waiting",
    deadlineMs: 60_000,
    async act(side, ctx) {
      const target = awaitingAgent(deps);
      const paneId = target?.paneId;
      if (!paneId) throw new Error("no agent is waiting for an answer");
      if (side === "tui") {
        // The picker's search covers agents, so the agent is reached the
        // way a user reaches it: search its name, not a pane id.
        await gotoTuiQuery(ctx, target?.label ?? "", (focusedPaneId) => focusedPaneId === paneId);
        await focusPaneTui(ctx, paneId);
        // Move from the default choice to the accepting one, then pick it.
        await ctx.tui!.send(new Uint8Array([0x1b, 0x5b, 0x42])); // ArrowDown
        await sleep(400);
        await ctx.tui!.send(new Uint8Array([0x0d])); // Enter
      } else {
        await openWorkspaceGui(ctx, deps.fixture.labels["wf-agents"] ?? "wf-agents", paneId);
        await focusPaneGui(ctx.gui!, terminalSelector(paneId));
        await pressKey(ctx.gui!, "ArrowDown");
        await sleep(400);
        await pressKey(ctx.gui!, "Enter");
      }
      await sleep(3000);
    },
    async verify(side, ctx) {
      const paneId = awaitingAgent(deps)?.paneId ?? "";
      // `pane read` returns scrollback too: a dismissed dialog's text
      // stays in history forever, so the whole window can never be the
      // signal. Only the tail — what is on screen NOW — tells whether
      // the agent is still asking.
      const output = ctx.herdr(["pane", "read", paneId, "--source", "recent", "--lines", "80"]);
      const tail = output.trimEnd().split("\n").slice(-15).join("\n");
      const stillAsking = /Quick safety check|trust this folder/i.test(tail);
      const state = ctx.herdr(["agent", "list"]);
      const blocked = state.includes('"agent_status":"blocked"');
      const answered = !stillAsking;
      return {
        pass: answered,
        failure: answered
          ? undefined
          : side === "tui"
            ? "the answer never reached the blocked agent"
            : "the answer never reached the blocked agent through the GUI",
        detail: {
          answered,
          stillBlocked: blocked,
          paneTail: output.slice(-700),
          agentList: state.slice(0, 600),
        },
      };
    },
  };
}

/**
 * Work continuity across workspace moves: the editor pane, the running
 * process and the agent states must survive a detour to another
 * workspace and back.
 */
export function workspaceContinuityTask(deps: TaskDeps): WorkflowTask {
  return {
    id: "workspace.switch.continuity",
    dimension: "response-performance",
    title: "Move between workspaces without losing work or agent state",
    deadlineMs: 40_000,
    async act(side, ctx) {
      if (side === "tui") {
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-scroll"] ?? "wf-scroll", deps.fixture.workspaces["wf-scroll"] ?? "");
        await sleep(500);
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-agents"] ?? "wf-agents", deps.fixture.workspaces["wf-agents"] ?? "");
        await sleep(500);
        await gotoWorkspaceTui(ctx, deps.fixture.labels["wf-edit"] ?? "wf-edit", deps.fixture.workspaces["wf-edit"] ?? "");
      } else {
        await clickByText(ctx.gui!, deps.fixture.labels["wf-scroll"] ?? "wf-scroll");
        await sleep(700);
        await clickByText(ctx.gui!, deps.fixture.labels["wf-agents"] ?? "wf-agents");
        await sleep(700);
        await clickByText(ctx.gui!, deps.fixture.labels["wf-edit"] ?? "wf-edit");
        await sleep(700);
      }
    },
    async verify(side, ctx) {
      const snapshot = ctx.herdr(["api", "snapshot"]);
      const labels = deps.fixture.agents.map((a) => a.label);
      const missingAgents = labels.filter((label) => !snapshot.includes(label));
      const statesKept = ["working", "blocked", "idle"].filter((s) => snapshot.includes(s));
      const editorAlive = ctx.herdr([
        "pane",
        "process-info",
        "--pane",
        deps.fixture.panes["wf-edit"] ?? "",
      ]).length > 0;
      const text = side === "tui" ? ctx.tui!.screenText() : await guiText(ctx.gui!);
      const editorVisible = text.includes("target.txt") || text.includes("wf-edit");
      return {
        pass: missingAgents.length === 0 && editorAlive && editorVisible,
        failure:
          missingAgents.length > 0
            ? `agent state lost after switching workspaces: ${missingAgents.join(", ")}`
            : !editorAlive
              ? "the editor process did not survive the workspace detour"
              : !editorVisible
                ? "the client did not show the editor workspace after coming back"
                : undefined,
        detail: {
          missingAgents,
          statesKept,
          editorAlive,
          editorVisible,
          screenSample: text.slice(0, 600),
        },
      };
    },
  };
}

/**
 * Client restart: the user's session, agents and processes belong to
 * the server, so a client restart must not cost any of them.
 */
export function clientRestartTask(deps: TaskDeps): WorkflowTask {
  return {
    id: "client.restart.continuity",
    dimension: "reconnect",
    title: "Restart the client without losing sessions, agents or processes",
    deadlineMs: 60_000,
    async act(side, ctx) {
      if (side === "tui") {
        await ctx.tui!.quit();
        const restarted = await TuiDriver.start({ session: ctx.session, rows: 30, cols: 100 });
        ctx.tui = restarted;
        await sleep(2500);
      } else {
        await ctx.gui!.send("Page.reload", { ignoreCache: false });
        // The renderer needs a moment before __herdrT3Ui exists again —
        // poll instead of assuming it is already back.
        const deadline = Date.now() + 20_000;
        for (;;) {
          const ok = await ctx.gui!
            .evaluate<boolean>("!!window.__herdrT3Ui?.observe")
            .catch(() => false);
          if (ok) break;
          if (Date.now() > deadline) throw new Error("the app never came back after reload");
          await sleep(500);
        }
        await ctx.gui!.evaluate("window.__herdrT3Ui.observe()");
      }
    },
    async verify(side, ctx) {
      const snapshot = ctx.herdr(["api", "snapshot"]);
      const labels = deps.fixture.agents.map((a) => a.label);
      const missing = labels.filter((label) => !snapshot.includes(label));
      const text = side === "tui" ? ctx.tui!.screenText() : await guiText(ctx.gui!);
      const clientAlive = text.trim().length > 0;
      return {
        pass: missing.length === 0 && clientAlive,
        failure:
          missing.length > 0
            ? `agents did not survive the client restart: ${missing.join(", ")}`
            : !clientAlive
              ? "the client came back blank"
              : undefined,
        detail: { missing, screenSample: text.slice(0, 600) },
      };
    },
  };
}

/** Every task of the corpus, in execution order. */
export function workflowTasks(deps: TaskDeps): WorkflowTask[] {
  return [
    editorRoundTripTask(deps),
    scrollbackReadTask(deps),
    agentVisibilityTask(deps),
    agentPromptTask(deps),
    workspaceContinuityTask(deps),
    clientRestartTask(deps),
  ];
}

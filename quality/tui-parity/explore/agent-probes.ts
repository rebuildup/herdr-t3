#!/usr/bin/env bun
/**
 * Agent-area exploratory probes (issue #640, PROTOCOL P10/P11/P15+).
 *
 * Runs against the workflow fixture (`run.ts seed-workflow`) which
 * starts real agents (claude/codex) in a dedicated workspace. Both
 * clients attach to the SAME seeded session and the probe samples
 * what each client surfaces while the agents move through
 * blocked/working/idle — the states a user actually triages.
 *
 *   P10  agent state is legible beyond colour (status text/label)
 *   P11  a blocked agent surfaces somewhere observable
 *   P15  with several agents, "which needs action now" is answerable
 *   P16-P19 agent management ops — recorded notExecuted: the parity
 *        host exposes no agent rename/focus/close acts; the scripted
 *        corpus (agents.* tasks) covers the prompt path instead.
 *
 * Run under the workflow-fixture wrappers so HERDR_SOCKET (tui leg)
 * or HERDR_SOCKET + HERDR_PARITY_HOST_BIN (native leg) plus
 * HERDR_T3_WORKFLOW_FIXTURE are exported:
 *
 *   quality/tui-parity/agent-tui.sh    <session> -- bun .../agent-probes.ts --side tui    --session S
 *   quality/tui-parity/native.sh       <session> -- bun .../agent-probes.ts --side native --session S
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { TuiDriver } from "../lib/tui.ts";
import { herdrRunner } from "../lib/workflow.ts";
import { createNativeClient, startNativeHost, type NativeHost } from "../lib/native.ts";
import type { WorkflowFixture } from "../lib/workflow.ts";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

interface Observation {
  probe: string;
  area: string;
  side: string;
  seen: string;
  detail?: Record<string, unknown>;
  notExecuted?: string | undefined;
}

function flag(args: string[], name: string): string | undefined {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : undefined;
}

function gitSha(): string {
  try {
    return execFileSync("git", ["rev-parse", "--short=8", "HEAD"], { encoding: "utf8" }).trim();
  } catch {
    return "unknown";
  }
}

interface AgentRow {
  label: string;
  state: string;
  awaiting: boolean;
}

async function main() {
  const args = process.argv.slice(2);
  const side = flag(args, "--side") ?? "tui";
  const session = flag(args, "--session");
  if (!session) throw new Error("--session is required");
  const fixturePath =
    flag(args, "--fixture") ?? process.env.HERDR_T3_WORKFLOW_FIXTURE ?? "";
  if (!fixturePath) throw new Error("no workflow fixture — run under a seed-workflow wrapper");
  const fixture = JSON.parse(readFileSync(fixturePath, "utf8")) as WorkflowFixture;
  const outDir =
    flag(args, "--out") ?? join("docs", "design", "evidence", "tui-parity", gitSha());
  mkdirSync(outDir, { recursive: true });

  const obs: Observation[] = [];
  const push = (o: Observation) => {
    obs.push(o);
    console.log(`[probe] ${o.probe} ${o.seen}`);
  };
  const { runJson } = herdrRunner(session);
  const serverAgents = (): AgentRow[] => {
    try {
      const r = runJson<{ result?: { agents?: { name?: string; agent_status?: string; pane_id?: string }[] } }>([
        "agent",
        "list",
      ]);
      return (r.result?.agents ?? []).map((a) => ({
        label: a.name ?? "?",
        state: a.agent_status ?? "unknown",
        awaiting: false,
      }));
    } catch {
      return [];
    }
  };

  // -- client attach -------------------------------------------------
  let closeClient: () => Promise<void>;
  /** What the client surfaces right now (native: visible text observe;
   *  TUI: the whole screen). */
  let clientText: () => Promise<string>;
  /** Structured agent rows when the client exposes them (native only). */
  let clientAgents: (() => Promise<unknown>) | undefined;

  if (side === "native") {
    const bin = process.env.HERDR_PARITY_HOST_BIN;
    if (!bin) throw new Error("HERDR_PARITY_HOST_BIN is not set — run under native.sh");
    const host: NativeHost = await startNativeHost({ binPath: bin });
    const readyBy = Date.now() + 30_000;
    for (;;) {
      const r = await host.call("observe", { assert: "state.workspaces" });
      if (r.ok && Array.isArray(r.value) && r.value.length > 0) break;
      if (Date.now() > readyBy) throw new Error("the native client never connected");
      await sleep(500);
    }
    await sleep(1500);
    const client = createNativeClient(host);
    clientText = () => client.visibleText();
    clientAgents = async () => {
      const r = await host.call("observe", { assert: "state.agents", params: {} });
      return r.ok ? r.value : { error: r.error };
    };
    closeClient = async () => {
      await host.close();
    };
  } else {
    const driver = await TuiDriver.start({ session, rows: 30, cols: 100 });
    await sleep(3000);
    clientText = async () => driver.screenText();
    closeClient = async () => {
      await driver.quit();
    };
  }

  try {
    /* -- sampling window: agents move through states ---------------- */
    interface Sample {
      t: number;
      server: AgentRow[];
      clientAgents: unknown;
      text: string;
    }
    const samples: Sample[] = [];
    const deadline = Date.now() + 75_000;
    while (Date.now() < deadline) {
      const [server, cAgents, text] = await Promise.all([
        Promise.resolve(serverAgents()),
        clientAgents ? clientAgents() : Promise.resolve(null),
        clientText(),
      ]);
      samples.push({ t: Date.now(), server, clientAgents: cAgents, text });
      await sleep(5_000);
    }

    const fixtureAgents = fixture.agents ?? [];
    const allStates = new Set<string>();
    for (const s of samples) for (const a of s.server) allStates.add(a.state);
    const clientAgentRows = samples.map((s) => s.clientAgents);
    const clientSawAgents = clientAgentRows.some(
      (r) => Array.isArray(r) && (r as unknown[]).length > 0,
    );

    /* -- P10: agent state legible beyond colour --------------------- */
    // The server reports states; the question is whether the client
    // surfaces them as text/labels a user can read, not just hue.
    // Status legibility includes glyph indicators (the TUI marks agent
    // state with ●/○ shapes, not words) — a non-colour channel either
    // way, but recorded separately so word-vs-glyph stays honest.
    const statusWords = /working|blocked|idle|done|waiting|ready|unknown/i;
    const statusGlyphs = /[●○◐◑⬤◉]/;
    const textWithStatus = samples.filter(
      (s) => statusWords.test(s.text) || statusGlyphs.test(s.text),
    );
    const textWithStatusWord = samples.filter((s) => statusWords.test(s.text));
    const agentLabelsInText = fixtureAgents.filter((a) =>
      samples.some((s) => s.text.includes(a.label.split("-")[0] ?? a.label)),
    );
    push({
      probe: "P10",
      area: "エージェント管理",
      side,
      seen: `serverStates=${JSON.stringify([...allStates])} clientAgentRows=${clientSawAgents} statusSignalInText=${textWithStatus.length}/${samples.length} statusWordInText=${textWithStatusWord.length}/${samples.length} agentLabelsVisible=${agentLabelsInText.length}/${fixtureAgents.length}`,
      detail: {
        fixtureAgents,
        clientAgentSamples: clientAgentRows.filter((r) => r !== null).slice(0, 4),
        serverTimeline: samples.map((s) => s.server.map((a) => `${a.label}:${a.state}`)),
      },
    });

    /* -- P11: blocked agent surfaces observably --------------------- */
    // Agents seeded through `agent start` typically sit in a startup
    // question (blocked). Look for any client-visible signal: status
    // text, agent name in chrome, or a notification-ish line.
    const blockedSamples = samples.filter((s) =>
      s.server.some((a) => /block|wait|question|prompt/i.test(a.state)),
    );
    const blockedTextHits = blockedSamples.filter((s) =>
      /block|waiting|needs|input|attention|❯|\?|[●○◐◑⬤◉]/i.test(s.text),
    );
    push({
      probe: "P11",
      area: "エージェント管理",
      side,
      seen: `blockedAgentSamples=${blockedSamples.length}/${samples.length} clientTextSignal=${blockedTextHits.length}/${blockedSamples.length}`,
      detail: {
        blockedTimeline: blockedSamples.slice(0, 6).map((s) => ({
          server: s.server.filter((a) => /block|wait|question|prompt/i.test(a.state)),
          textTail: s.text.slice(-300),
        })),
      },
      notExecuted:
        blockedSamples.length === 0
          ? "no agent entered a blocked/waiting state during the window"
          : undefined,
    });

    /* -- P15: multi-agent triage ------------------------------------ */
    // With several agents live, does the client let a user tell which
    // one needs action? Recorded as the distinct states observed plus
    // whether the client rows carry per-agent state.
    const distinctPerAgent = new Map<string, Set<string>>();
    for (const s of samples) {
      for (const a of s.server) {
        if (!distinctPerAgent.has(a.label)) distinctPerAgent.set(a.label, new Set());
        distinctPerAgent.get(a.label)!.add(a.state);
      }
    }
    const triage = [...distinctPerAgent.entries()].map(([label, states]) => ({
      label,
      states: [...states],
    }));
    push({
      probe: "P15",
      area: "エージェント管理",
      side,
      seen: `agents=${triage.length} statesPerAgent=${JSON.stringify(triage)}`,
      detail: { triage, fixtureAgents: fixtureAgents.length },
      notExecuted:
        triage.length < 2 ? "fewer than two agents reported by the server" : undefined,
    });

    /* -- P16-P19: agent management ops ------------------------------ */
    for (const p of ["P16", "P17", "P18", "P19"]) {
      push({
        probe: p,
        area: "エージェント管理",
        side,
        seen: "not driven — no client act surface for agent rename/focus/close",
        detail: {},
        notExecuted:
          "parity host exposes only select/input/scroll/expand acts; the scripted corpus agents.* tasks cover prompt/answer paths",
      });
    }
  } finally {
    await closeClient();
  }

  const out = join(outDir, `agent-probes-${side}.json`);
  writeFileSync(
    out,
    JSON.stringify(
      {
        format: "hoxay/tui-parity-agent-probes",
        version: 1,
        git_sha: gitSha(),
        recorded_at: new Date().toISOString(),
        side,
        session,
        fixtureAgents: fixture.agents ?? [],
        observations: obs,
      },
      null,
      1,
    ),
  );
  console.log(`probes: ${out} (${obs.length} observations)`);
}

main().catch((e) => {
  console.error(`agent-probes: ${(e as Error).message}`);
  process.exit(1);
});

#!/usr/bin/env bun
/**
 * Terminal-input probes for issue #640 §10.4 — the items the scripted
 * corpus never scanned: Japanese text (P3), truecolor (P4) and large
 * paste (P8).
 *
 * One scratch pane runs `printf <truecolor seq>; exec cat`, so the same
 * pane carries the colour probe output and accepts typed/pasted input.
 * The client under test is driven through its real input path:
 *
 *   tui    — TuiDriver pty bytes (what the herdr TUI forwards to the
 *            focused pane)
 *   native — herdr-parity-host `act input.text`/`input.key`
 *            (`vcx.simulate_input`/`simulate_keystrokes` — the real
 *            GPUI input pipeline)
 *
 * Verification is two-sided and honest:
 *   - server truth: `pane read` — the pane's own terminal, client-free
 *   - client view:  TUI engine `coloredRows()` (text+colours) /
 *                   native `observe terminal.text` + `terminal.grid`
 *
 * A probe that cannot run records `notExecuted` with the reason —
 * never a silent pass (PROTOCOL.md §0).
 *
 * Usage:
 *   bun quality/tui-parity/explore/terminal-probes.ts --side tui|native --session NAME [--out DIR]
 *
 * Run under the session wrappers so HERDR_SOCKET (tui.sh) or
 * HERDR_SOCKET + HERDR_PARITY_HOST_BIN (native.sh) are exported.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { TuiDriver } from "../lib/tui.ts";
import { focusPaneTui, gotoTuiQuery, paneInWorkspace } from "../lib/client.ts";
import { herdrRunner } from "../lib/workflow.ts";
import { createNativeClient, startNativeHost, type NativeHost } from "../lib/native.ts";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

interface Observation {
  probe: string;
  area: string;
  side: string;
  /** what was observed — facts, not verdicts */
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

/* ------------------------------------------------------------------ */
/* client observation surfaces                                         */
/* ------------------------------------------------------------------ */

interface ClientView {
  /** all visible text the client renders (chrome + pane content) */
  text(): Promise<string>;
  /** styled visible rows of the probe pane, or null when unavailable */
  styledRows(paneId: string): Promise<unknown>;
  /** deliver text through the client's real input path */
  sendText(text: string): Promise<void>;
  /** deliver text through the real IME composition path, when the
   *  client has one (bare insertText of CJK is held for composition
   *  and dropped by the input engine — a real user commits via IME) */
  sendComposed?(text: string): Promise<void>;
  /** deliver Enter through the client's real input path */
  pressEnter(): Promise<void>;
  /** re-assert pane focus before a key delivery — focus can lag a
   *  terminal remount, and a missed Enter reads as lost input */
  refocus?(): Promise<void>;
  close(): Promise<void>;
}

async function tuiView(session: string): Promise<{ view: ClientView; driver: TuiDriver }> {
  const driver = await TuiDriver.start({ session, rows: 30, cols: 100 });
  await sleep(3000); // first chord after attach is swallowed (F-001)
  return {
    driver,
    view: {
      async text() {
        return driver.screenText();
      },
      async styledRows() {
        return driver.coloredRows();
      },
      async sendText(text: string) {
        await driver.sendText(text);
      },
      async pressEnter() {
        await driver.send(new Uint8Array([0x0d]));
      },
      async close() {
        await driver.quit();
      },
    },
  };
}

async function nativeView(
  session: string,
  paneId: string,
  label: string,
): Promise<{ view: ClientView; host: NativeHost }> {
  const bin = process.env.HERDR_PARITY_HOST_BIN;
  if (!bin) throw new Error("HERDR_PARITY_HOST_BIN is not set — run under native.sh");
  const host = await startNativeHost({ binPath: bin });
  // Same readiness wait the workflow leg uses: the first snapshot
  // (sidebar workspace rows) proves the bridge connected.
  const readyBy = Date.now() + 30_000;
  for (;;) {
    const r = await host.call("observe", { assert: "state.workspaces" });
    const rows = r.ok ? (r.value as unknown[]) : [];
    if (rows.length > 0) break;
    if (Date.now() > readyBy) throw new Error("the native client never connected");
    await sleep(500);
  }
  await sleep(1500);
  const client = createNativeClient(host);
  return {
    host,
    view: {
      async text() {
        return client.visibleText();
      },
      async styledRows(paneId: string) {
        const r = await host.call("observe", {
          assert: "terminal.grid",
          params: { id: paneId },
        });
        return r.ok ? r.value : { error: r.error };
      },
      async sendText(text: string) {
        // `id` pins delivery to the probe pane's surface — without it
        // the act targets whatever holds keyboard focus, which can lag
        // or land on a neighbouring pane's terminal.
        const r = await host.call("act", {
          action: "input.text",
          target: "terminal.pane",
          params: { text, id: paneId },
        });
        if (!r.ok) throw new Error(`input.text failed: ${r.error}`);
      },
      async sendComposed(text: string) {
        const r = await host.call("act", {
          action: "input.ime",
          target: "terminal.pane",
          params: { text, id: paneId },
        });
        if (!r.ok) throw new Error(`input.ime failed: ${r.error}`);
      },
      async pressEnter() {
        await client.pressKey("Enter");
      },
      async refocus() {
        // Keys dispatch to the focused element — re-assert the pane
        // focus right before Enter so a remount can't swallow it.
        await client.focusPane(paneId, label);
      },
      async close() {
        await host.close();
      },
    },
  };
}

/* ------------------------------------------------------------------ */
/* probes                                                              */
/* ------------------------------------------------------------------ */

/** Runs carrying the probe's truecolour markers, flattened for search. */
function gridHasColor(rows: unknown, text: string, fg: string): boolean {
  if (!Array.isArray(rows)) return false;
  for (const row of rows as { runs?: { text?: string; fg?: string | null }[] }[]) {
    for (const run of row.runs ?? []) {
      if ((run.text ?? "").includes(text) && run.fg === fg) return true;
    }
  }
  return false;
}

function gridText(rows: unknown): string {
  if (!Array.isArray(rows)) return "";
  return (rows as { runs?: { text?: string }[] }[])
    .map((row) => (row.runs ?? []).map((r) => r.text ?? "").join(""))
    .join("\n");
}

async function main() {
  const args = process.argv.slice(2);
  const side = flag(args, "--side") ?? "tui";
  const session = flag(args, "--session");
  if (!session) throw new Error("--session is required");
  const outDir =
    flag(args, "--out") ?? join("docs", "design", "evidence", "tui-parity", gitSha());
  mkdirSync(outDir, { recursive: true });

  const { run, runJson } = herdrRunner(session);
  const obs: Observation[] = [];
  const push = (o: Observation) => {
    obs.push(o);
    console.log(`[probe] ${o.probe} ${o.seen.slice(0, 100)}`);
  };

  /* -- fixture: one pane, colour output then `cat` ------------------ */

  const label = `probe-term-${side}-${Date.now().toString(36).slice(-5)}`;
  const ws = runJson<{ result?: { workspace?: { workspace_id?: string } } }>([
    "workspace",
    "create",
    "--label",
    label,
  ]);
  const workspaceId = ws.result?.workspace?.workspace_id ?? "";
  const listed = runJson<{
    result?: { panes?: { pane_id?: string; workspace_id?: string }[] };
  }>(["pane", "list", "--workspace", workspaceId]);
  const paneId =
    (listed.result?.panes ?? []).find((p) => p.workspace_id === workspaceId)?.pane_id ?? "";
  if (!paneId) throw new Error("the probe workspace has no pane");

  // Truecolour markers + bold, then a plain `cat` for the input probes.
  // The sequences are the probe payload itself: 38;2/48;2 RGB and SGR 1.
  // `tee` keeps a byte-exact capture of everything the pane received —
  // `pane read` caps at ~999 scrollback lines, which silently truncates
  // the P8 window (verified against a client-free `pane send-text`).
  const capturePath = `/tmp/hoxay-p8-${session}.txt`;
  run([
    "pane",
    "run",
    paneId,
    `sh -c 'printf "\\033[38;2;255;0;0mTC-RED\\033[0m \\033[48;2;0;255;0mTC-GREEN\\033[0m \\033[1;38;2;0;0;255mTC-BOLDBG\\033[0m\\n"; exec cat | tee ${capturePath}'`,
  ]);
  await sleep(2000);

  /* -- client under test --------------------------------------------- */

  let view: ClientView;
  let nativeHost: NativeHost | undefined;
  if (side === "tui") {
    const tv = await tuiView(session);
    view = tv.view;
    // The TUI renders one workspace at a time: reach the probe
    // workspace through the picker first (the same path a user takes),
    // then walk pane focus inside it.
    await gotoTuiQuery(tv.driver, runJson, label, (pane) =>
      paneInWorkspace(runJson, pane, workspaceId),
    );
    await focusPaneTui(tv.driver, runJson, paneId);
  } else {
    const nv = await nativeView(session, paneId, label);
    view = nv.view;
    nativeHost = nv.host;
    const client = createNativeClient(nativeHost);
    await client.selectWorkspace(label, workspaceId);
    await client.focusPane(paneId, label);
  }

  /* -- P4: truecolor -------------------------------------------------- */

  {
    const server = run(["pane", "read", paneId, "--source", "visible", "--lines", "20"]);
    const serverHas = /TC-RED|TC-GREEN|TC-BOLDBG/.test(server);
    const styled = await view.styledRows(paneId);
    const clientText = side === "tui" ? await view.text() : gridText(styled);
    const textSeen = /TC-RED/.test(clientText);
    // Expected resolved colours: fg #ff0000 on TC-RED, bg #00ff00 on
    // TC-GREEN, fg #0000ff (+bold flag) on TC-BOLDBG.
    const red = gridHasColor(styled, "TC-RED", "#ff0000");
    const greenBg = Array.isArray(styled)
      ? (styled as { runs?: { text?: string; bg?: string | null }[] }[]).some((row) =>
          (row.runs ?? []).some(
            (r) => (r.text ?? "").includes("TC-GREEN") && r.bg === "#00ff00",
          ),
        )
      : false;
    const blue = Array.isArray(styled)
      ? (styled as { runs?: { text?: string; fg?: string | null; flags?: number }[] }[]).some(
          (row) =>
            (row.runs ?? []).some(
              (r) =>
                (r.text ?? "").includes("TC-BOLDBG") &&
                r.fg === "#0000ff" &&
                (r.flags ?? 0) !== 0,
            ),
        )
      : false;
    push({
      probe: "P4",
      area: "端末互換性",
      side,
      seen: `server=${serverHas} clientText=${textSeen} fg#ff0000=${red} bg#00ff00=${greenBg} boldBlue=${blue}`,
      detail: {
        paneId,
        serverSample: server.slice(-300),
        styledSample: JSON.stringify(styled).slice(0, 800),
      },
      notExecuted: Array.isArray(styled)
        ? undefined
        : `styled rows unavailable: ${JSON.stringify(styled).slice(0, 200)}`,
    });
  }

  /* -- P3: Japanese text ---------------------------------------------- */

  {
    const jp = "こんにちは世界、🗾 結合文字é 全角ＡＢＣ　タブ\t後";
    // Each side delivers through its real text path: the TUI forwards
    // pty bytes (what an IME commit produces there), the native client
    // goes through GPUI's composition commit — bare insertText of CJK
    // is held for composition by the input engine.
    if (view.sendComposed) await view.sendComposed(jp);
    else await view.sendText(jp);
    // The first input after an observe-mode attach promotes the pane
    // to the writable operator role (issue #584) — buffered ops flush
    // only once the writable subscribe lands, so delivery can lag.
    // Poll the pane's own echo (tty echo shows typed bytes before
    // Enter) instead of assuming a fixed delay.
    let deliverMs = -1;
    const d0 = Date.now();
    while (Date.now() - d0 < 10_000) {
      const echo = run(["pane", "read", paneId, "--source", "visible", "--lines", "15"]);
      if (echo.includes("こんにちは")) {
        deliverMs = Date.now() - d0;
        break;
      }
      await sleep(300);
    }
    await view.refocus?.();
    await view.pressEnter();
    await sleep(1200);
    const server = run(["pane", "read", paneId, "--source", "recent", "--lines", "30"]);
    const serverHas = server.includes("こんにちは世界") && server.includes("結合文字");
    // The echoed line may sit above the client's visible window; the
    // styled grid / screen text is checked for whatever IS rendered —
    // absence there is an observation, not silently assumed.
    const styled = await view.styledRows(paneId);
    const styledText = side === "tui" ? "" : gridText(styled);
    const screen = await view.text();
    const clientHas =
      screen.includes("こんにちは") || styledText.includes("こんにちは");
    push({
      probe: "P3",
      area: "端末互換性",
      side,
      seen: `serverEcho=${serverHas} clientShows=${clientHas} deliverMs=${deliverMs}`,
      detail: {
        sent: jp,
        serverTail: server.slice(-400),
        clientSample: (styledText || screen).slice(-400),
      },
    });
  }

  /* -- P8: large paste ------------------------------------------------- */

  {
    const lines = 1200;
    const chunk: string[] = [];
    for (let i = 0; i < lines; i++) {
      chunk.push(`P8-LINE-${String(i).padStart(4, "0")} ${"x".repeat(60)}`);
    }
    const payload = chunk.join("\n") + "\n";
    const bytes = Buffer.byteLength(payload, "utf8");
    const t0 = Date.now();
    // The client's real path takes the whole string at once; a paste
    // this size is exactly what bracketed-paste/insertText delivers.
    await view.sendText(payload);
    const sendMs = Date.now() - t0;
    await sleep(1500);
    await view.refocus?.();
    await view.pressEnter();
    // Delivery drains asynchronously (pty queue → cat → scrollback);
    // poll until the observed line set stops growing so a slow drain
    // is not misread as loss.
    let server = "";
    let seen = 0;
    let stable = 0;
    const deadline = Date.now() + 20_000;
    while (Date.now() < deadline && stable < 3) {
      await sleep(700);
      server = run(["pane", "read", paneId, "--source", "recent", "--lines", "4000"]);
      const now = (server.match(/P8-LINE-/g) ?? []).length;
      stable = now === seen ? stable + 1 : 0;
      seen = now;
    }
    // Byte-exact truth: the tee capture holds every byte the pane
    // received. The scrollback read is kept as a secondary signal —
    // it caps at ~999 lines, so its count is a lower bound only.
    let cap = "";
    try {
      cap = readFileSync(capturePath, "utf8");
    } catch {
      /* capture missing — record what the scrollback shows */
    }
    const capSeen = (cap.match(/P8-LINE-/g) ?? []).length;
    const capIdx = [...cap.matchAll(/P8-LINE-(\d+)/g)].map((m) => Number(m[1]));
    const capMin = capIdx.length ? Math.min(...capIdx) : -1;
    const capMax = capIdx.length ? Math.max(...capIdx) : -1;
    const indices = [...server.matchAll(/P8-LINE-(\d+)/g)].map((m) => Number(m[1]));
    const min = indices.length ? Math.min(...indices) : -1;
    const max = indices.length ? Math.max(...indices) : -1;
    // Client still answers after the paste?
    let alive = true;
    try {
      await view.text();
    } catch {
      alive = false;
    }
    push({
      probe: "P8",
      area: "端末互換性",
      side,
      seen: `bytes=${bytes} sendMs=${sendMs} captureLines=${capSeen}/${lines} captureRange=${capMin}..${capMax} scrollbackLines=${seen} scrollbackRange=${min}..${max} clientAlive=${alive}`,
      detail: {
        payloadBytes: bytes,
        sendMs,
        capturePath,
        serverTail: server.slice(-300),
      },
    });
  }

  await view.close();
  if (nativeHost) await nativeHost.close();

  const out = join(outDir, `terminal-probes-${side}.json`);
  writeFileSync(
    out,
    JSON.stringify(
      {
        format: "hoxay/tui-parity-terminal-probes",
        version: 1,
        git_sha: execFileSync("git", ["rev-parse", "HEAD"], { encoding: "utf8" }).trim(),
        recorded_at: new Date().toISOString(),
        side,
        session,
        paneId,
        workspaceId,
        observations: obs,
      },
      null,
      1,
    ),
  );
  console.log(`probes: ${out} (${obs.length} observations)`);
}

main().catch((e) => {
  console.error(`terminal-probes: ${(e as Error).message}`);
  process.exit(1);
});

/*
 * Minimal Electron-leg capture for the #1015 L1b same-state comparison:
 * navigate the dev build (vite :5737 proxying the dev bridge), pin dark
 * appearance, wait for the app shell, capture one 1440x900 PNG.
 *
 * The bridge decides which herdr session is live — start it with
 * HERDR_SOCKET pointed at the same isolated session capture-cpui.sh
 * used (default UI_SESSION=ht3cpui).
 *
 * Usage: bun scripts/capture-electron-state.ts <out.png> [baseUrl]
 */
import { assertBridgeTargetIsolated } from "./verify-guard";

const OUT = process.argv[2] ?? "docs/design/evidence/electron-state.png";
const BASE = process.argv[3] ?? "http://localhost:5737/";
const CHROME =
  process.env.CHROME ??
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const PORT = 9334;
const SESSION = process.env.UI_SESSION ?? "ht3cpui";

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function waitFor(expr: string, label: string, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const v = await evaluate(expr).catch(() => undefined);
    if (v) return v;
    if (Date.now() > deadline) throw new Error(`timeout waiting for ${label}`);
    await sleep(250);
  }
}

async function launchChrome() {
  const proc = Bun.spawn(
    [
      CHROME,
      "--headless=new",
      `--remote-debugging-port=${PORT}`,
      "--no-first-run",
      "--user-data-dir=" +
        (process.env.HERDR_T3_CDP_PROFILE ?? `${process.env.HOME}/.cache/herdr-t3-cdp-state`),
      "about:blank",
    ],
    { stdout: "ignore", stderr: "pipe" },
  );
  for (let i = 0; i < 50; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${PORT}/json/list`);
      const targets = (await res.json()) as { type: string }[];
      if (targets.some((t) => t.type === "page")) return proc;
    } catch {}
    await sleep(200);
  }
  proc.kill();
  throw new Error("chrome devtools endpoint never came up");
}

let seq = 0;
const pending = new Map<
  number,
  { resolve: (v: unknown) => void; reject: (e: unknown) => void }
>();
let ws: WebSocket;

function send(method: string, params: Record<string, unknown> = {}): Promise<unknown> {
  const id = ++seq;
  ws.send(JSON.stringify({ id, method, params }));
  return new Promise((res, rej) => pending.set(id, { resolve: res, reject: rej }));
}

async function evaluate(expression: string): Promise<unknown> {
  const res = (await send("Runtime.evaluate", {
    expression,
    awaitPromise: true,
    returnByValue: true,
  })) as { result?: { value?: unknown }; exceptionDetails?: unknown };
  if (res.exceptionDetails) {
    throw new Error(`evaluate failed: ${JSON.stringify(res.exceptionDetails)}`);
  }
  return res.result?.value;
}

const proc = await launchChrome();
try {
  const targets = (await (
    await fetch(`http://127.0.0.1:${PORT}/json/list`)
  ).json()) as { type: string; webSocketDebuggerUrl: string }[];
  const page = targets.find((t) => t.type === "page")!;
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  ws.onmessage = (ev) => {
    const msg = JSON.parse(String(ev.data)) as {
      id?: number;
      result?: unknown;
      error?: unknown;
    };
    if (msg.id && pending.has(msg.id)) {
      const p = pending.get(msg.id)!;
      pending.delete(msg.id);
      msg.error ? p.reject(msg.error) : p.resolve(msg.result);
    }
  };

  await send("Page.enable");
  await send("Runtime.enable");
  await send("Emulation.setDeviceMetricsOverride", {
    width: 1440,
    height: 900,
    deviceScaleFactor: 2,
    mobile: false,
  });

  // Isolation guard: refuse to capture the maintainer's live session.
  await send("Page.navigate", { url: BASE });
  await waitFor(`document.readyState === "complete"`, "load");
  await assertBridgeTargetIsolated(BASE, {
    env: { ...process.env, UI_SESSION: SESSION },
  });

  // Pin dark appearance before first paint of the app shell, matching
  // the CPUI capture (Appearance::System on a dark desktop) and the
  // capture-evidence convention.
  await evaluate(`localStorage.setItem("herdr-t3:appearance", "dark")`);
  await send("Page.navigate", { url: BASE });
  await waitFor(
    `!!document.querySelector("[data-workspace-id], nav, aside")`,
    "app shell",
  );
  // Wait for bridge data: sidebar workspace rows rendered.
  await waitFor(
    `document.body.innerText.includes("ui-")`,
    "workspace rows",
    20_000,
  );
  await sleep(1200);

  await evaluate(
    `new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))`,
  );
  const res = (await send("Page.captureScreenshot", { format: "png" })) as {
    data: string;
  };
  await Bun.write(OUT, Buffer.from(res.data, "base64"));
  console.log(`captured ${OUT}`);
} finally {
  proc.kill();
}

/**
 * Local herdr server lifecycle (ADR-0039, issue #719).
 *
 * hoxay ensures the local herdr server is running at connect time but
 * never owns it: no stop on exit, no second server on a live socket.
 * Socket/env resolution stays with `herdr_socket_path()` — `HERDR_SOCKET`
 * and named-session overrides are honored because both the probe RPC and
 * the spawned `herdr server` read the same environment.
 */
import { spawn } from "node:child_process";
import { HerdrError, herdrRpc } from "./herdr.ts";

export interface EnsureHerdrDeps {
  /** Connectivity probe; default is a `session.snapshot` RPC. */
  probe?: () => Promise<unknown>;
  /** Detached `herdr server` spawn; resolves once the process exists. */
  spawnServer?: () => Promise<void>;
  sleep?: (ms: number) => Promise<void>;
  now?: () => number;
  /** Total budget covering spawn + socket readiness. */
  deadlineMs?: number;
  pollMs?: number;
  probeTimeoutMs?: number;
}

const PROBE_METHOD = "session.snapshot";
const DEFAULT_DEADLINE_MS = 15_000;
const DEFAULT_POLL_MS = 250;
const DEFAULT_PROBE_TIMEOUT_MS = 2_000;

function defaultProbe(timeoutMs: number): Promise<unknown> {
  return herdrRpc(PROBE_METHOD, {}, { timeoutMs });
}

function defaultSpawn(): Promise<void> {
  return new Promise((resolve, reject) => {
    const child = spawn("herdr", ["server"], { detached: true, stdio: "ignore" });
    child.once("error", (error) => reject(error));
    child.once("spawn", () => {
      // The server must outlive hoxay (ADR-0039 §2): detach from our
      // process group bookkeeping and never wait on it.
      child.unref();
      resolve();
    });
  });
}

const message = (error: unknown): string =>
  error instanceof Error ? error.message : String(error);

/**
 * Ensure a local herdr server answers RPCs. Fast path: one probe; on any
 * failure spawn `herdr server` detached (a server already running makes
 * it exit benignly with "already running") and poll until the deadline.
 * Throws `herdr_missing` when the binary cannot be spawned and
 * `herdr_start_timeout` when the socket never answers — callers surface
 * these as the boot failure, never as fabricated state.
 */
export async function ensureHerdrServer(deps: EnsureHerdrDeps = {}): Promise<void> {
  const sleep = deps.sleep ?? ((ms: number) => new Promise((r) => setTimeout(r, ms)));
  const now = deps.now ?? (() => Date.now());
  const deadlineMs = deps.deadlineMs ?? DEFAULT_DEADLINE_MS;
  const pollMs = deps.pollMs ?? DEFAULT_POLL_MS;
  const probeTimeoutMs = deps.probeTimeoutMs ?? DEFAULT_PROBE_TIMEOUT_MS;
  const probe = deps.probe ?? (() => defaultProbe(probeTimeoutMs));
  const spawnServer = deps.spawnServer ?? defaultSpawn;

  let lastError: unknown;
  try {
    await probe();
    return;
  } catch (error) {
    lastError = error;
  }

  try {
    await spawnServer();
  } catch (error) {
    throw new HerdrError("herdr_missing", `cannot start herdr server: ${message(error)}`);
  }

  const deadline = now() + deadlineMs;
  while (now() < deadline) {
    await sleep(pollMs);
    try {
      await probe();
      return;
    } catch (error) {
      lastError = error;
    }
  }
  throw new HerdrError(
    "herdr_start_timeout",
    `herdr server did not answer within ${deadlineMs}ms (last error: ${message(lastError)})`,
  );
}

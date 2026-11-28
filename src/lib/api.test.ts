import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import type { ClientFrame, ServerFrame } from "../../shared/protocol";
import { ApiError, connectBridge, LOCAL_MACHINE, rpc } from "./api";

/**
 * rpc() transport tests (issue #649) over a fake `window.herdrT3`
 * desktop bridge: frames are captured, rpc_result frames are injected
 * back through the registered onFrame listener — the same path the real
 * preload uses.
 */

interface FakeBridge {
  sent: ClientFrame[];
  emit(frame: ServerFrame): void;
}

function installFakeBridge(): FakeBridge {
  const sent: ClientFrame[] = [];
  let listener: ((frame: ServerFrame) => void) | null = null;
  (globalThis as { herdrT3?: unknown }).herdrT3 = {
    sendFrame(frame: ClientFrame) {
      sent.push(frame);
    },
    onFrame(l: (frame: ServerFrame) => void) {
      listener = l;
      return () => {
        if (listener === l) listener = null;
      };
    },
    health: () => Promise.resolve({}),
    snapshot: () => Promise.resolve({ ok: true }),
  };
  return { sent, emit: (frame) => listener?.(frame) };
}

function lastRpcFrame(sent: ClientFrame[]): Extract<ClientFrame, { type: "rpc" }> {
  const frame = [...sent].reverse().find((f) => f.type === "rpc");
  if (!frame || frame.type !== "rpc") throw new Error("no rpc frame sent");
  return frame;
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

describe("rpc() waiter lifecycle", () => {
  let bridge: FakeBridge;
  let disconnect: () => void;

  beforeAll(() => {
    bridge = installFakeBridge();
    disconnect = connectBridge();
  });

  afterAll(() => {
    disconnect();
    delete (globalThis as { herdrT3?: unknown }).herdrT3;
  });

  test("resolves when the matching rpc_result arrives", async () => {
    const pending = rpc<{ ok: boolean }>("agent.get", { agent: "a" }, LOCAL_MACHINE, {
      timeoutMs: 5_000,
    });
    await sleep(0);
    const frame = lastRpcFrame(bridge.sent);
    bridge.emit({
      type: "rpc_result",
      id: frame.id,
      ok: true,
      result: { ok: true },
      machine: LOCAL_MACHINE,
    });
    await expect(pending).resolves.toEqual({ ok: true });
  });

  test("identical concurrent read-only calls share one flight", async () => {
    const before = bridge.sent.filter((f) => f.type === "rpc").length;
    const a = rpc("worktree.list", {}, LOCAL_MACHINE, { timeoutMs: 5_000 });
    const b = rpc("worktree.list", {}, LOCAL_MACHINE, { timeoutMs: 5_000 });
    await sleep(0);
    const after = bridge.sent.filter((f) => f.type === "rpc").length;
    expect(after - before).toBe(1);
    const frame = lastRpcFrame(bridge.sent);
    bridge.emit({
      type: "rpc_result",
      id: frame.id,
      ok: true,
      result: { worktrees: [] },
      machine: LOCAL_MACHINE,
    });
    await expect(a).resolves.toEqual({ worktrees: [] });
    await expect(b).resolves.toEqual({ worktrees: [] });
  });

  test("a lost rpc_result times out instead of pending forever", async () => {
    // session.snapshot is read-only → covered by the single-flight map;
    // this is the #649 poison case: the waiter must reject AND release
    // the flight so the next identical call is not stuck behind it.
    const pending = rpc("session.snapshot", {}, LOCAL_MACHINE, { timeoutMs: 60 });
    await expect(pending).rejects.toBeInstanceOf(ApiError);
    await pending.catch((e: unknown) => {
      expect((e as ApiError).code).toBe("timeout");
    });

    const before = bridge.sent.filter((f) => f.type === "rpc").length;
    const retry = rpc("session.snapshot", {}, LOCAL_MACHINE, { timeoutMs: 5_000 });
    await sleep(0);
    const after = bridge.sent.filter((f) => f.type === "rpc").length;
    expect(after - before).toBe(1);
    const frame = lastRpcFrame(bridge.sent);
    bridge.emit({
      type: "rpc_result",
      id: frame.id,
      ok: true,
      result: { snapshot: { panes: [] } },
      machine: LOCAL_MACHINE,
    });
    await expect(retry).resolves.toEqual({ snapshot: { panes: [] } });
  });

  test("a late rpc_result after timeout does not resurrect the waiter", async () => {
    const pending = rpc("agent.read", { agent: "b" }, LOCAL_MACHINE, { timeoutMs: 60 });
    await pending.catch(() => {});
    const frame = lastRpcFrame(bridge.sent);
    // Result arrives after the waiter was already timed out: ignored.
    bridge.emit({
      type: "rpc_result",
      id: frame.id,
      ok: true,
      result: { late: true },
      machine: LOCAL_MACHINE,
    });
    // A fresh call must still work — nothing leaked.
    const next = rpc("agent.read", { agent: "b" }, LOCAL_MACHINE, { timeoutMs: 5_000 });
    await sleep(0);
    const nextFrame = lastRpcFrame(bridge.sent);
    bridge.emit({
      type: "rpc_result",
      id: nextFrame.id,
      ok: true,
      result: { fresh: true },
      machine: LOCAL_MACHINE,
    });
    await expect(next).resolves.toEqual({ fresh: true });
  });
});

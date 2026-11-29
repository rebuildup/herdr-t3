/**
 * Native (gpui) client for the comparison corpus (issue #640).
 *
 * The corpus speaks the client-agnostic surface (`ComparisonClient` in
 * `client.ts`); this module is the native implementation of it, speaking a
 * JSON-lines protocol to the **product** host (`crates/herdr-ui`'s binary).
 *
 * The protocol is the one the UI conformance harness already uses
 * (`harness/ui/adapters/gpui.ts`), so the framing is shared:
 *
 *   request   {"id":N,"cmd":"act"|"observe"|"setup"|"shutdown","action":…,
 *              "target":…,"params":{…},"assert":…}
 *   reply     {"id":N,"ok":true,"value":…} | {"id":N,"ok":false,"error":"…"}
 *
 * The verbs this client needs — the contract the product host implements:
 *
 *   observe "state.workspaces"      → [{machine, workspace_id, title, selected}]
 *   observe "state.visible_text"    → the text the user can see
 *   observe "state.agents"          → [{id, label, state}]
 *   act     "select" "workspace.item" {id}          → select a workspace
 *   act     "select" "terminal.pane" {id}           → focus a pane
 *   act     "expand" "agent.shelf"   {name}          → expand an agent shelf
 *   act     "input.text"             {text}          → type into the focused surface
 *   act     "input.key"              {key}           → press a key
 *
 * A verb the product does not implement answers `ok:false` — the client
 * treats that as "this client has no such affordance" (the TUI has no
 * collapsible agent shelves either), so a missing affordance degrades the
 * check instead of failing the run.
 */

import { spawn, type Subprocess } from "bun";
import type { ComparisonClient } from "./client.ts";

interface NativeReply {
  id: number;
  ok: boolean;
  value?: unknown;
  error?: string;
}

export interface NativeClientOptions {
  /** The product host binary (the `herdr-ui` binary). */
  binPath: string;
  /** Extra arguments for the host. */
  args?: string[];
  /** Environment for the host. */
  env?: Record<string, string>;
}

export interface NativeHost {
  /** Send a request and wait for its reply. */
  call(
    cmd: "act" | "observe" | "setup" | "shutdown",
    extra: Record<string, unknown>,
  ): Promise<NativeReply>;
  /** Stop the host. */
  close(): Promise<void>;
}

/** Spawn the product host and speak the JSON-lines protocol with it. */
export async function startNativeHost(opts: NativeClientOptions): Promise<NativeHost> {
  const proc: Subprocess = spawn([opts.binPath, ...(opts.args ?? [])], {
    stdin: "pipe",
    stdout: "pipe",
    stderr: "inherit",
    env: { ...process.env, ...(opts.env ?? {}) },
  });
  if (proc.exitCode !== null) throw new Error(`native host exited early (${proc.exitCode})`);

  const stdout = proc.stdout as unknown as ReadableStream<Uint8Array>;
  const stdin = proc.stdin as unknown as { write: (s: string) => void; flush: () => void };
  const reader = stdout.getReader();
  const dec = new TextDecoder();
  let buf = "";
  const pending = new Map<number, { resolve: (r: NativeReply) => void }>();
  let nextId = 1;
  let closed = false;

  void (async () => {
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        buf += dec.decode(value, { stream: true });
        let nl: number;
        while ((nl = buf.indexOf("\n")) >= 0) {
          const line = buf.slice(0, nl).trim();
          buf = buf.slice(nl + 1);
          if (!line) continue;
          const msg = JSON.parse(line) as NativeReply;
          pending.get(msg.id)?.resolve(msg);
          pending.delete(msg.id);
        }
      }
    } catch {
      /* stdout closed */
    }
    closed = true;
    for (const p of pending.values()) p.resolve({ id: -1, ok: false, error: "host closed" });
    pending.clear();
  })();

  const call = (cmd: NativeReply extends never ? never : "act" | "observe" | "setup" | "shutdown", extra: Record<string, unknown>): Promise<NativeReply> => {
    if (closed) return Promise.resolve({ id: -1, ok: false, error: "host closed" });
    const id = nextId++;
    return new Promise((resolve) => {
      pending.set(id, { resolve });
      stdin.write(`${JSON.stringify({ id, cmd, ...extra })}\n`);
      stdin.flush();
    });
  };

  return {
    call,
    async close() {
      await call("shutdown", {});
      try {
        proc.kill();
      } catch {
        /* already gone */
      }
    },
  };
}

/**
 * The native implementation of the comparison surface.
 *
 * The `workspaceId` is what the server calls the workspace; the label is
 * what the user sees. The native sidebar keys its rows by id, so the id is
 * what the selection uses, and the label is only there for a client that
 * renders labels.
 */
export function createNativeClient(host: NativeHost): ComparisonClient {
  const observe = async (assert: string): Promise<unknown> => {
    const r = await host.call("observe", { assert });
    if (!r.ok) throw new Error(r.error ?? `observe ${assert} failed`);
    return r.value;
  };

  const act = async (action: string, target: string, params: Record<string, unknown>): Promise<boolean> => {
    const r = await host.call("act", { action, target, params });
    // A missing affordance is not a failure of the run: the TUI has no
    // collapsible agent shelves either.
    return r.ok;
  };

  return {
    async selectWorkspace(label: string, workspaceId: string): Promise<void> {
      const rows = (await observe("state.workspaces")) as {
        machine?: string;
        workspace_id: string;
        title?: string;
      }[];
      const row = rows.find((r) => r.workspace_id === workspaceId) ?? rows.find((r) => r.title === label);
      if (!row) throw new Error(`the native client does not show the workspace ${label} (${workspaceId})`);
      const ok = await act("select", "workspace.item", { id: row.workspace_id, machine: row.machine });
      if (!ok) throw new Error(`the native client could not select the workspace ${label}`);
    },
    async visibleText(): Promise<string> {
      return String((await observe("state.visible_text")) ?? "");
    },
    async expandAgentShelves(): Promise<void> {
      const agents = (await observe("state.agents")) as { state?: string }[];
      const shelves = ["Attention", "Working", "Done", "Idle", "Snoozed", "Settled"];
      for (const shelf of shelves) {
        await act("expand", "agent.shelf", { name: shelf });
      }
      void agents;
    },
    async focusPane(paneId: string, workspaceLabel?: string): Promise<void> {
      if (workspaceLabel) {
        await act("select", "workspace.item", { label: workspaceLabel });
      }
      const ok = await act("select", "terminal.pane", { id: paneId });
      if (!ok) throw new Error(`the native client could not focus the pane ${paneId}`);
    },
    async sendText(text: string): Promise<void> {
      await act("input.text", "terminal.pane", { text });
    },
    async pressKey(key: string): Promise<void> {
      await act("input.key", "terminal.pane", { key });
    },
  };
}

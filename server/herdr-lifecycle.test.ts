import { describe, expect, test } from "bun:test";
import { HerdrError } from "./herdr.ts";
import { ensureHerdrServer } from "./herdr-lifecycle.ts";

/*
 * herdr server ensure contract (ADR-0039, issue #719): probe first, spawn
 * `herdr server` detached only when the socket does not answer, poll until
 * the deadline, and fail honestly — never fabricate a reachable server.
 */

const instant = {
  sleep: () => Promise.resolve(),
  now: (() => {
    let t = 0;
    return () => (t += 1);
  })(),
};

describe("ensureHerdrServer", () => {
  test("returns without spawning when the probe already answers", async () => {
    let spawned = 0;
    let probes = 0;
    await ensureHerdrServer({
      probe: () => {
        probes++;
        return Promise.resolve({});
      },
      spawnServer: () => {
        spawned++;
        return Promise.resolve();
      },
      ...instant,
    });
    expect(probes).toBe(1);
    expect(spawned).toBe(0);
  });

  test("spawns once then resolves when the socket comes up", async () => {
    let spawned = 0;
    let probes = 0;
    await ensureHerdrServer({
      probe: () => {
        probes++;
        return probes < 3 ? Promise.reject(new Error("connect_failed")) : Promise.resolve({});
      },
      spawnServer: () => {
        spawned++;
        return Promise.resolve();
      },
      ...instant,
    });
    expect(spawned).toBe(1);
    expect(probes).toBe(3);
  });

  test("rejects herdr_missing when the server cannot be spawned", async () => {
    await expect(
      ensureHerdrServer({
        probe: () => Promise.reject(new Error("connect_failed")),
        spawnServer: () => Promise.reject(new Error("spawn herdr ENOENT")),
        ...instant,
      }),
    ).rejects.toMatchObject({ code: "herdr_missing" });
  });

  test("rejects herdr_start_timeout when the socket never answers", async () => {
    let spawned = 0;
    const error = await ensureHerdrServer({
      probe: () => Promise.reject(new Error("connect_failed")),
      spawnServer: () => {
        spawned++;
        return Promise.resolve();
      },
      deadlineMs: 5,
      pollMs: 1,
      now: (() => {
        let t = 0;
        return () => (t += 2);
      })(),
      sleep: () => Promise.resolve(),
    }).then(
      () => null,
      (e: unknown) => e,
    );
    expect(spawned).toBe(1);
    expect(error).toBeInstanceOf(HerdrError);
    expect((error as HerdrError).code).toBe("herdr_start_timeout");
  });
});

import { afterEach, describe, expect, test } from "bun:test";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { adoptLegacyProfileDir } from "./profileMigration.ts";

const dirs: string[] = [];

function appData(): string {
  const dir = mkdtempSync(join(tmpdir(), "hoxay-profile-migration-"));
  dirs.push(dir);
  return dir;
}

afterEach(() => {
  while (dirs.length) rmSync(dirs.pop()!, { recursive: true, force: true });
});

describe("adoptLegacyProfileDir (issue #662)", () => {
  test("copies the legacy profile forward once and retains it", () => {
    const base = appData();
    mkdirSync(join(base, "herdr-t3", "logs"), { recursive: true });
    writeFileSync(join(base, "herdr-t3", "bridge-status.json"), '{"ok":true}');
    writeFileSync(join(base, "herdr-t3", "logs", "herdr-t3.log"), "line\n");

    expect(adoptLegacyProfileDir(base, "hoxay", "herdr-t3")).toBe("copied");
    expect(readFileSync(join(base, "hoxay", "bridge-status.json"), "utf8")).toBe('{"ok":true}');
    expect(readFileSync(join(base, "hoxay", "logs", "herdr-t3.log"), "utf8")).toBe("line\n");
    // legacy directory is the rollback path — never removed or modified
    expect(readFileSync(join(base, "herdr-t3", "bridge-status.json"), "utf8")).toBe('{"ok":true}');

    // second launch does not re-copy: a newer file in the live profile wins
    writeFileSync(join(base, "hoxay", "bridge-status.json"), '{"ok":false}');
    expect(adoptLegacyProfileDir(base, "hoxay", "herdr-t3")).toBe("skipped");
    expect(readFileSync(join(base, "hoxay", "bridge-status.json"), "utf8")).toBe('{"ok":false}');
  });

  test("is a no-op when the legacy profile does not exist", () => {
    const base = appData();
    expect(adoptLegacyProfileDir(base, "hoxay", "herdr-t3")).toBe("skipped");
    expect(existsSync(join(base, "hoxay"))).toBe(false);
  });

  test("is a no-op for fresh installs where neither dir exists", () => {
    const base = appData();
    expect(adoptLegacyProfileDir(base, "hoxay-dev", "herdr-t3-dev")).toBe("skipped");
  });

  test("never overwrites an existing target even when legacy exists", () => {
    const base = appData();
    mkdirSync(join(base, "hoxay"), { recursive: true });
    writeFileSync(join(base, "hoxay", "marker"), "new");
    mkdirSync(join(base, "herdr-t3"), { recursive: true });
    writeFileSync(join(base, "herdr-t3", "marker"), "old");
    expect(adoptLegacyProfileDir(base, "hoxay", "herdr-t3")).toBe("skipped");
    expect(readFileSync(join(base, "hoxay", "marker"), "utf8")).toBe("new");
  });
});

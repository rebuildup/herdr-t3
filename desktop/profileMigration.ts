/**
 * userData profile migration for the hoxay brand rename (issue #662,
 * ADR-0038 §2). Electron derives `userData` from the app name, so
 * `productName: herdr-t3 -> hoxay` moved the profile directory. On first
 * launch under the new name the legacy directory is copied forward once;
 * the legacy directory is retained untouched as the rollback path.
 *
 * Persisted keys (`herdr-t3:*` localStorage, file names) are unchanged,
 * so the copied profile works as-is. A failed copy must never block
 * startup — callers get "failed" and continue with a fresh profile.
 */
import { cpSync, existsSync } from "node:fs";
import { join } from "node:path";

export type ProfileMigrationResult = "copied" | "skipped" | "failed";

export function adoptLegacyProfileDir(
  appDataDir: string,
  dirName: string,
  legacyDirName: string,
  log?: (level: "info" | "warn", stage: string, message: string) => void,
): ProfileMigrationResult {
  if (dirName === legacyDirName) return "skipped";
  const next = join(appDataDir, dirName);
  const legacy = join(appDataDir, legacyDirName);
  try {
    if (existsSync(next) || !existsSync(legacy)) return "skipped";
    cpSync(legacy, next, { recursive: true });
    log?.("info", "userData.migrated", `${legacyDirName} -> ${dirName}`);
    return "copied";
  } catch (error) {
    log?.("warn", "userData.migrate-failed", error instanceof Error ? error.message : String(error));
    return "failed";
  }
}

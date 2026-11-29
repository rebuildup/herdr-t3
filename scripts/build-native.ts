/**
 * Bundles the GPUI product host (`herdr-ui`) as `hoxay.app` (issue #728,
 * program #718/#720).
 *
 * The native shell is the desktop product path; the Electron/web build
 * remains the fallback. Output: `native-dist/hoxay.app` (gitignored).
 *
 *   bun scripts/build-native.ts            # debug binary (fast, dev smoke)
 *   bun scripts/build-native.ts --release  # release binary (distribution)
 *
 * The bundle reuses `build/icon.icns` from scripts/generate-brand-icons.ts
 * and keeps bundle id `com.github.rebuildup.herdr-t3` — the appId rename
 * is deferred to the native distribution boundary per
 * docs/migration/brand-migration.md (separate ADR + migrate story).
 */
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync, copyFileSync, chmodSync } from "node:fs";
import { join } from "node:path";

const ROOT = join(import.meta.dir, "..");
const PROFILE = process.argv.includes("--release") ? "--release" : "";
const OUT = join(ROOT, "native-dist", "hoxay.app");
const ICON = join(ROOT, "build", "icon.icns");

const pkg = JSON.parse(readFileSync(join(ROOT, "package.json"), "utf8")) as { version: string };

// crates/terminal-core links the native libghostty-vt archive; on a clean
// checkout (managed installs, fresh clones) it must be built first —
// ensure-native.sh is a no-op when the artifact already exists (#746).
execFileSync(join(ROOT, "scripts", "ghostty-vt", "ensure-native.sh"), [], {
  cwd: ROOT,
  stdio: "inherit",
});

execFileSync("cargo", ["build", "-p", "herdr-ui", PROFILE].filter(Boolean), {
  cwd: ROOT,
  stdio: "inherit",
});

const binName = PROFILE ? "herdr-ui" : "herdr-ui";
const binSrc = join(ROOT, "target", PROFILE ? "release" : "debug", binName);
if (!existsSync(binSrc)) throw new Error(`missing binary: ${binSrc}`);

const contents = join(OUT, "Contents");
mkdirSync(join(contents, "MacOS"), { recursive: true });
mkdirSync(join(contents, "Resources"), { recursive: true });

// Product executable name is `hoxay`; the cargo target stays `herdr-ui`
// (internal runtime name, brand-migration.md three-layer model).
copyFileSync(binSrc, join(contents, "MacOS", "hoxay"));
chmodSync(join(contents, "MacOS", "hoxay"), 0o755);

if (existsSync(ICON)) {
  copyFileSync(ICON, join(contents, "Resources", "icon.icns"));
} else {
  console.warn("build/icon.icns missing — run `bun scripts/generate-brand-icons.ts` first");
}

const plist = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
\t<key>CFBundleDevelopmentRegion</key><string>en</string>
\t<key>CFBundleExecutable</key><string>hoxay</string>
\t<key>CFBundleIdentifier</key><string>com.github.rebuildup.herdr-t3</string>
\t<key>CFBundleName</key><string>hoxay</string>
\t<key>CFBundleDisplayName</key><string>hoxay</string>
\t<key>CFBundlePackageType</key><string>APPL</string>
\t<key>CFBundleShortVersionString</key><string>${pkg.version}</string>
\t<key>CFBundleVersion</key><string>${pkg.version}</string>
\t<key>CFBundleIconFile</key><string>icon</string>
\t<key>LSMinimumSystemVersion</key><string>13.0</string>
\t<key>NSHighResolutionCapable</key><true/>
\t<key>NSSupportsAutomaticGraphicsSwitching</key><false/>
</dict>
</plist>
`;
writeFileSync(join(contents, "Info.plist"), plist);

// Ad-hoc signature: local launch + dev distribution. Developer ID
// signing/notarization is a release-pipeline concern (pc-setup), not
// this script.
if (process.platform === "darwin") {
  try {
    execFileSync("codesign", ["--force", "--deep", "--sign", "-", OUT], { stdio: "inherit" });
  } catch {
    console.warn("codesign failed — bundle still usable for local launch");
  }
}

console.log(`native bundle: ${OUT}`);

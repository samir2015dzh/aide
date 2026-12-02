#!/usr/bin/env node
// Builds the Mac app (docs/desktop-app.md §6.5, §6.7; 工单 #232 P1) into dist/:
//   dist/Aide-macos-<arch>/Aide.app          the app
//   dist/Aide-macos-<arch>.zip               the update, as Squirrel.Mac downloads it (ditto, keeps signatures)
//   dist/Aide-macos-<arch>.dmg               on macOS: the disk image to install from (hdiutil)
//   dist/RELEASES-darwin-<arch>.json         the feed naming the zip (main/updater.ts)
//
// The app:
//   Contents/MacOS/Aide, Resources/app.asar             Electron: main, preload and the page
//   Contents/Helpers/aided                              the daemon (and every command); the LaunchAgent's program
//   Contents/Helpers/aide                               the agents' CLI
//   Contents/Library/LaunchAgents/com.aide.app.daemon.plist   aided as a LaunchAgent (platform/mac.ts)
//
// Signing: with MAC_SIGN_IDENTITY (a Developer ID Application identity in the keychain) the app is signed with the
// hardened runtime, each program in Helpers first; with MAC_NOTARIZE_KEY_FILE, MAC_NOTARIZE_KEY_ID and
// MAC_NOTARIZE_ISSUER (an App Store Connect API key) it is notarized and stapled, and the DMG after it. Without an
// identity the app is signed ad hoc: it runs, but Gatekeeper asks before the first start (Open Anyway in System
// Settings › Privacy & Security) and Squirrel.Mac cannot update it (an update must carry the running app's Developer
// ID). The owner has no Apple developer account yet (工单 #232 裁定记录（二）), so releases are ad hoc for now.
//
// Needs Go and Node, on any system; signing, the DMG and notarizing need macOS (codesign, hdiutil, xcrun), so
// elsewhere only the app (unsigned) and its zip are made.
//
// Environment:
//   VERSION                     version (default: package.json's)
//   AIDE_ARCH                   arm64 (default) or x64
//   AIDE_DIST                   where to put it all (default: dist/)
//   AIDE_RELEASE_URL            where the release's files are downloaded from, for the feed
//   MAC_SIGN_IDENTITY           "Developer ID Application: …" (else ad hoc)
//   MAC_NOTARIZE_KEY_FILE, MAC_NOTARIZE_KEY_ID, MAC_NOTARIZE_ISSUER   notarize with this App Store Connect API key
//   AIDE_UPDATE_FEED            test builds only: where the app looks for updates (default: the latest GitHub release)
import { packager } from "@electron/packager";
import { flipFuses, FuseV1Options, FuseVersion } from "@electron/fuses";
import { execFileSync } from "node:child_process";
import { sign } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { releaseCatalog } from "../src/shared/update.ts";
import enNotes from "../src/locales/en/releases.json" with { type: "json" };
import zhNotes from "../src/locales/zh-CN/releases.json" with { type: "json" };
import { macIcons } from "./mac-icons.mjs";

const desktop = path.resolve(import.meta.dirname, "..");
const root = path.resolve(desktop, "../..");
const dist = path.resolve(process.env.AIDE_DIST || path.join(root, "dist"));
const pkg = JSON.parse(fs.readFileSync(path.join(desktop, "package.json"), "utf8"));
const version = process.env.VERSION || pkg.version;
const electronVersion = JSON.parse(fs.readFileSync(path.join(desktop, "node_modules/electron/package.json"), "utf8")).version;
const arch = process.env.AIDE_ARCH || "arm64";
if (!["x64", "arm64"].includes(arch)) throw new Error(`AIDE_ARCH: ${arch}`);
const tmp = path.join(dist, `tmp-mac-${arch}`);
const onMac = process.platform === "darwin";
const identity = process.env.MAC_SIGN_IDENTITY || "";
const notarize = !!(process.env.MAC_NOTARIZE_KEY_FILE && process.env.MAC_NOTARIZE_KEY_ID && process.env.MAC_NOTARIZE_ISSUER);
if (notarize && !identity) throw new Error("notarizing needs MAC_SIGN_IDENTITY: Apple notarizes Developer ID–signed apps only");

const sh = (cmd, args, opts = {}) => execFileSync(cmd, args, { stdio: "inherit", ...opts });
const step = (s) => console.log(`› ${s}`);

fs.rmSync(tmp, { recursive: true, force: true });
fs.mkdirSync(tmp, { recursive: true });

step("building the page and the main process");
const staged = path.join(tmp, "app");
sh("pnpm", ["--dir", desktop, "build"], { env: { ...process.env, VERSION: version, AIDE_DESKTOP_OUT: staged } });
fs.writeFileSync(
  path.join(staged, "package.json"),
  JSON.stringify({ name: "aide", productName: "Aide", version, main: "main/index.js", type: "module" }, null, 2),
);

step(`building aided and aide (darwin/${arch})`);
const bin = path.join(tmp, "bin");
// No build names a server: logging in asks for it (docs/accounts.md).
const ldflags = `-s -w -X github.com/samir2015dzh/aide/internal/machine.Version=${version}`;
const goEnv = { ...process.env, GOOS: "darwin", GOARCH: arch === "x64" ? "amd64" : "arm64", CGO_ENABLED: "0" };
for (const [name, cmd] of [["aided", "./cmd/aided"], ["aide", "./cmd/aide"]]) {
  sh("go", ["build", "-trimpath", "-ldflags", ldflags, "-o", path.join(bin, name), cmd], { cwd: root, env: goEnv });
}

step("drawing the icon");
const icns = path.join(tmp, "Aide.icns");
macIcons(icns);

step("packaging Aide.app");
const [built] = await packager({
  dir: staged,
  out: tmp,
  name: "Aide",
  executableName: "Aide",
  electronVersion,
  platform: "darwin",
  arch,
  appVersion: version,
  buildVersion: version,
  appBundleId: "com.aide.app",
  appCategoryType: "public.app-category.developer-tools",
  icon: icns,
  darwinDarkModeSupport: true,
  extendInfo: {
    // aide://wake?code=… and the other links the app opens (platform/mac.ts registerLinks).
    CFBundleURLTypes: [{ CFBundleURLName: "Aide", CFBundleURLSchemes: ["aide"] }],
    // The two languages the app speaks (docs/desktop-app.md §6.6): macOS offers Aide's language per app from these.
    CFBundleLocalizations: ["en", "zh_CN"],
    CFBundleDevelopmentRegion: "en",
    // SMAppService (the LaunchAgent, open at login): macOS 13 and later (工单 #232 裁定第 5 条, for now).
    LSMinimumSystemVersion: "13.0",
    NSHumanReadableCopyright: "Aide",
  },
  asar: true,
  prune: false,
  overwrite: true,
});
const layout = path.join(dist, `Aide-macos-${arch}`);
fs.rmSync(layout, { recursive: true, force: true });
fs.renameSync(built, layout);
const appDir = path.join(layout, "Aide.app");
const contents = path.join(appDir, "Contents");
// Chromium's and Electron's own words: only the app's languages stay.
const res = path.join(contents, "Resources");
for (const f of fs.readdirSync(res)) if (f.endsWith(".lproj") && !["en.lproj", "zh_CN.lproj"].includes(f)) fs.rmSync(path.join(res, f), { recursive: true });
fs.mkdirSync(path.join(res, "zh_CN.lproj"), { recursive: true });
fs.mkdirSync(path.join(res, "en.lproj"), { recursive: true });

step("flipping Electron fuses");
await flipFuses(path.join(contents, "MacOS", "Aide"), {
  version: FuseVersion.V1,
  resetAdHocDarwinSignature: onMac && !identity,
  [FuseV1Options.RunAsNode]: false,
  [FuseV1Options.EnableCookieEncryption]: true,
  [FuseV1Options.EnableNodeOptionsEnvironmentVariable]: false,
  [FuseV1Options.EnableNodeCliInspectArguments]: false,
  [FuseV1Options.EnableEmbeddedAsarIntegrityValidation]: true,
  [FuseV1Options.OnlyLoadAppFromAsar]: true,
  [FuseV1Options.GrantFileProtocolExtraPrivileges]: false,
});

step("adding the daemon, the CLI and the LaunchAgent");
const helpers = path.join(contents, "Helpers");
fs.mkdirSync(helpers, { recursive: true });
for (const name of ["aided", "aide"]) {
  fs.copyFileSync(path.join(bin, name), path.join(helpers, name));
  fs.chmodSync(path.join(helpers, name), 0o755);
}
const agents = path.join(contents, "Library", "LaunchAgents");
fs.mkdirSync(agents, { recursive: true });
fs.copyFileSync(path.join(desktop, "build", "com.aide.app.daemon.plist"), path.join(agents, "com.aide.app.daemon.plist"));

if (onMac) {
  if (identity) {
    step(`signing with ${identity}`);
    const { signAsync } = await import("@electron/osx-sign");
    const entitlements = path.join(desktop, "build", "entitlements.mac.plist");
    await signAsync({
      app: appDir,
      identity,
      platform: "darwin",
      // The programs in Helpers are signed first, each with the hardened runtime (osx-sign walks the bundle).
      optionsForFile: () => ({ hardenedRuntime: true, entitlements }),
    });
  } else {
    step("signing ad hoc (no MAC_SIGN_IDENTITY: not for distribution through Gatekeeper)");
    // Sign nested frameworks/helpers first, then the outer bundle without --deep so Helpers keep --options runtime.
    const frameworks = path.join(contents, "Frameworks");
    if (fs.existsSync(frameworks)) {
      for (const entry of fs.readdirSync(frameworks)) {
        sh("codesign", ["--force", "--deep", "--sign", "-", path.join(frameworks, entry)]);
      }
    }
    for (const name of ["aided", "aide"]) sh("codesign", ["--force", "--sign", "-", "--options", "runtime", path.join(helpers, name)]);
    sh("codesign", ["--force", "--sign", "-", appDir]);
  }
  sh("codesign", ["--verify", "--deep", "--strict", "--verbose=2", appDir]);
  if (notarize) {
    step("notarizing the app");
    const { notarize: notarizeApp } = await import("@electron/notarize");
    await notarizeApp({ appPath: appDir, appleApiKey: process.env.MAC_NOTARIZE_KEY_FILE, appleApiKeyId: process.env.MAC_NOTARIZE_KEY_ID, appleApiIssuer: process.env.MAC_NOTARIZE_ISSUER });
    sh("xcrun", ["stapler", "staple", appDir]);
    sh("spctl", ["--assess", "--type", "execute", "--verbose", appDir]);
  }
}
console.log(`✓ ${appDir}`);

step("the update: a zip and its feed");
const zip = path.join(dist, `Aide-macos-${arch}.zip`);
fs.rmSync(zip, { force: true });
if (onMac) sh("ditto", ["-c", "-k", "--sequesterRsrc", "--keepParent", appDir, zip]);
else sh("zip", ["-qry", zip, "Aide.app"], { cwd: layout });
const releaseURL = process.env.AIDE_RELEASE_URL || `https://github.com/samir2015dzh/aide/releases/download/v${version}`;
const feed = path.join(dist, `RELEASES-darwin-${arch}.json`);
// Squirrel.Mac's JSON feed (serverType "json"): the release it updates to, its zip; aideNotes as on Windows.
fs.writeFileSync(feed, JSON.stringify({
  currentRelease: version,
  releases: [{ version, updateTo: { version, name: version, pub_date: new Date().toISOString(), notes: "", url: `${releaseURL}/${path.basename(zip)}` } }],
  aideNotes: releaseCatalog(enNotes, zhNotes, version),
  signed: !!identity,
}, null, 2));
if (process.env.RELEASE_SIGNING_KEY_FILE) {
  fs.writeFileSync(`${feed}.sig`, sign("sha256", fs.readFileSync(feed), fs.readFileSync(process.env.RELEASE_SIGNING_KEY_FILE, "utf8")));
}
console.log(`✓ ${zip}\n✓ ${feed}`);

if (onMac) {
  step("the disk image");
  const dmg = path.join(dist, `Aide-macos-${arch}.dmg`);
  const src = path.join(tmp, "dmg");
  fs.rmSync(src, { recursive: true, force: true });
  fs.mkdirSync(src);
  sh("ditto", [appDir, path.join(src, "Aide.app")]);
  fs.symlinkSync("/Applications", path.join(src, "Applications"));
  fs.rmSync(dmg, { force: true });
  sh("hdiutil", ["create", "-volname", "Aide", "-srcfolder", src, "-fs", "HFS+", "-format", "UDZO", "-ov", dmg]);
  if (identity) sh("codesign", ["--force", "--sign", identity, dmg]);
  if (notarize) {
    const { notarize: notarizeDmg } = await import("@electron/notarize");
    await notarizeDmg({ appPath: dmg, appleApiKey: process.env.MAC_NOTARIZE_KEY_FILE, appleApiKeyId: process.env.MAC_NOTARIZE_KEY_ID, appleApiIssuer: process.env.MAC_NOTARIZE_ISSUER });
    sh("xcrun", ["stapler", "staple", dmg]);
  }
  console.log(`✓ ${dmg}`);
}
fs.rmSync(tmp, { recursive: true, force: true });

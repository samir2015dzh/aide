import { SessionStatus } from "@aide/proto/session";
import { app, autoUpdater, BrowserWindow, net, powerMonitor, shell } from "electron";
import { createHash, verify } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { Readable, Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import { feedNotes, nextCheckDelay, nextUpdate, releaseCatalog, resumedFrom, squirrelFailure, awayBeforeUpdate, updateWhileAway, type ReleaseNote, type Update, type UpdateEvent, type UpdateInfo } from "../shared/update";
import { world, worldListeners } from "./notify";
import { platform } from "./platform";
import { mainWindow, showUpdates } from "./windows";

// Squirrel.Mac verifies the Developer ID signature and installs on quit. The
// Windows app is unsigned: its feed is signed with the release key, and names
// the package's hash; the app checks both, and Squirrel.Windows installs the
// package from a folder of the app's beside the running version, which the
// next start runs (docs/windows.md §6.2). All checks are quiet; opening the
// update window is always a deliberate user action.
declare const __AIDE_UPDATE_FEED__: string;
declare const __AIDE_RELEASE_VERSION__: string;
declare const __AIDE_RELEASE_PUBKEY__: string;
const feedURL = `${__AIDE_UPDATE_FEED__ || "https://github.com/samir2015dzh/aide/releases/latest/download"}/RELEASES-${process.platform}-${process.arch}.json`;
// The Windows app installed by its Setup.exe only (not development and test runs).
const supported = app.isPackaged && (platform.token === "mac" || platform.installed);
/** The Windows feed's package: where, its SHA-256, and Squirrel's RELEASES line for it. */
type WindowsPackage = { url: string; sha256: string; releases: string };
let windowsPackage: WindowsPackage | undefined;
/**
 * A Mac release signed ad hoc (no Developer ID yet, 工单 #232 P1: the feed says signed: false): Squirrel.Mac cannot
 * install it over this app, so it is not downloaded here; Download Update opens its disk image in the browser.
 */
let macDiskImage: string | undefined;
let update: Update = { state: supported ? "idle" : "unsupported" };
export const updateListeners = new Set<() => void>();
/** The feed's release notes, as last read. */
let remoteNotes: ReleaseNote[] = [];

type Settings = {
  autoDownload: boolean;
  checkedAt: number | null;
  attemptedAt: number | null;
  failures: number;
  snoozedVersion: string;
  snoozedUntil: number;
};
const settingsFile = () => path.join(app.getPath("userData"), "updates.json");
let settings: Settings | undefined;
function prefs(): Settings {
  if (!settings) {
    let saved: Partial<Settings> = {};
    try {
      const value = JSON.parse(fs.readFileSync(settingsFile(), "utf8"));
      if (value && typeof value === "object") saved = value;
    } catch { /* First launch. */ }
    settings = {
      autoDownload: saved.autoDownload !== false,
      checkedAt: typeof saved.checkedAt === "number" ? saved.checkedAt : null,
      attemptedAt: typeof saved.attemptedAt === "number" ? saved.attemptedAt : null,
      failures: typeof saved.failures === "number" ? Math.max(0, saved.failures) : 0,
      snoozedVersion: typeof saved.snoozedVersion === "string" ? saved.snoozedVersion : "",
      snoozedUntil: typeof saved.snoozedUntil === "number" ? saved.snoozedUntil : 0,
    };
  }
  return settings;
}
function save() {
  try {
    fs.mkdirSync(path.dirname(settingsFile()), { recursive: true });
    fs.writeFileSync(settingsFile(), JSON.stringify(prefs()));
  } catch (e) { console.warn("could not save update preferences:", e); }
}

export function setAutoDownload(on: boolean): UpdateInfo {
  prefs().autoDownload = on;
  save();
  if (on && update.state === "available" && !macDiskImage) download();
  else changed();
  return updateInfo();
}

export function snooze() {
  if (update.state !== "ready" && update.state !== "available") return;
  prefs().snoozedVersion = update.version;
  prefs().snoozedUntil = Date.now() + 24 * 60 * 60_000;
  save();
  changed();
}

export function updateInfo(): UpdateInfo {
  const p = prefs();
  return { version: app.getVersion(), autoDownload: p.autoDownload, checkedAt: p.checkedAt,
    attemptedAt: p.attemptedAt, snoozedVersion: p.snoozedVersion, snoozedUntil: p.snoozedUntil, update };
}
/** The notes of the feed's releases and of this version's history, which is read when a window shows it. */
export async function releaseNotes(): Promise<ReleaseNote[]> {
  const [en, zh] = await Promise.all([import("../locales/en/releases.json"), import("../locales/zh-CN/releases.json")]);
  const bundled = releaseCatalog(en.default, zh.default, __AIDE_RELEASE_VERSION__);
  return [...remoteNotes, ...bundled.filter((n) => !remoteNotes.some((r) => r.version === n.version))];
}
function apply(e: UpdateEvent): Update {
  update = nextUpdate(update, e);
  changed();
  return update;
}
function changed() {
  updateListeners.forEach((f) => f());
  const info = updateInfo();
  for (const w of BrowserWindow.getAllWindows()) if (!w.isDestroyed() && !w.webContents.isDestroyed()) w.webContents.send("update", info);
}

let timer: NodeJS.Timeout | undefined;
function delay() {
  const p = prefs();
  return nextCheckDelay(p.checkedAt, p.attemptedAt, p.failures, Date.now());
}
function schedule(minimum = 0) {
  clearTimeout(timer);
  if (!supported || ["unsupported", "downloading", "ready"].includes(update.state)) return;
  timer = setTimeout(() => net.isOnline() ? check() : schedule(5 * 60_000), Math.max(minimum, delay()));
}
/** A wake or online event catches up only if the last successful check is stale. */
export function catchUp() {
  if (update.state !== "checking") schedule(10_000);
}
function failed(reason: "network" | "location" | "download", message: string) {
  prefs().attemptedAt = Date.now();
  prefs().failures++;
  save();
  apply({ type: "error", reason, message });
  schedule();
}

export function startUpdater() {
  worldListeners.add(restartStaleDaemon);
  if (!supported) return;
  // Windows: set to the downloaded package's folder (startDownload).
  if (platform.token === "mac") {
    try { autoUpdater.setFeedURL({ url: feedURL, serverType: "json" }); }
    catch (e) { console.warn("updates off:", e); update = { state: "unsupported" }; return; }
  }
  autoUpdater.on("update-available", () => apply({ type: "download" }));
  autoUpdater.on("update-downloaded", (_e, _notes, name) => {
    prefs().failures = 0;
    save();
    apply({ type: "downloaded", version: name || ("version" in update ? update.version : "") });
    clearTimeout(timer);
    if (platform.token === "win") whileAway();
  });
  autoUpdater.on("update-not-available", () => { prefs().failures = 0; save(); apply({ type: "not-available" }); schedule(); });
  autoUpdater.on("error", (e) => {
    console.warn("update:", e);
    if (update.state !== "ready") failed(squirrelFailure(e.message), e.message);
  });
  schedule(30_000);
  powerMonitor.on("resume", catchUp);
  let online = net.isOnline();
  setInterval(() => {
    const next = net.isOnline();
    if (next && !online) catchUp();
    online = next;
  }, 60_000);
}

/** Validates an ad-hoc Mac release disk-image URL: must be HTTPS ending in .dmg. */
function safeMacDiskImage(zip: unknown): string | undefined {
  if (typeof zip !== "string" || !zip.endsWith(".zip")) return undefined;
  try {
    const u = new URL(zip.slice(0, -4) + ".dmg");
    if (u.protocol !== "https:") return undefined;
    return u.toString();
  } catch {
    return undefined;
  }
}

/** Manual checks bypass freshness and backoff; concurrent calls share the active operation. */
export async function check() {
  if (["unsupported", "checking", "downloading", "ready"].includes(update.state)) return;
  clearTimeout(timer);
  prefs().attemptedAt = Date.now();
  apply({ type: "check" });
  try {
    const res = await net.fetch(feedURL, { cache: "no-store", signal: AbortSignal.timeout(30_000) });
    if (!res.ok && res.status !== 404) throw new Error(`${feedURL}: HTTP ${res.status}`);
    const body = res.status === 404 ? "" : await res.text();
    if (body && (platform.token === "win" || platform.token === "mac")) await verifyFeed(body);
    const feed = body ? JSON.parse(body) : { currentRelease: "" };
    if (typeof feed.currentRelease !== "string") throw new Error("Invalid update feed: currentRelease is missing");
    if (platform.token === "win") windowsPackage = feed.package;
    const zip: unknown = feed.releases?.[0]?.updateTo?.url;
    macDiskImage = platform.token === "mac" && feed.signed === false ? safeMacDiskImage(zip) : undefined;
    remoteNotes = feedNotes(feed.aideNotes);
    prefs().checkedAt = Date.now();
    const next = apply({ type: "feed", latest: feed.currentRelease, current: app.getVersion(), autoDownload: prefs().autoDownload && !macDiskImage });
    if (next.state !== "downloading") prefs().failures = 0;
    save();
    if (next.state === "downloading") startDownload();
    else schedule();
  } catch (e) {
    console.warn("update check:", e);
    failed("network", e instanceof Error ? e.message : String(e));
  }
}
/** The Windows download under way: Cancel Download aborts it (工单 #291 #35). */
let downloading: AbortController | undefined;
function startDownload() {
  const fail = (e: unknown) => failed("download", e instanceof Error ? e.message : String(e));
  if (platform.token === "mac") {
    try { autoUpdater.checkForUpdates(); }
    catch (e) { fail(e); }
    return;
  }
  if (downloading) return;
  const stop = new AbortController();
  downloading = stop;
  void downloadPackage(stop.signal).then((dir) => {
    apply({ type: "progress", received: "received" in update && update.received ? update.received : 0, total: "total" in update && update.total ? update.total : 0, cancellable: false });
    autoUpdater.setFeedURL({ url: dir });
    autoUpdater.checkForUpdates();
  }).catch((e) => {
    // Stopped by the owner: the version is there to download again, from where it stopped; the next check may.
    if (stop.signal.aborted) { apply({ type: "cancel" }); schedule(); }
    else fail(e);
  }).finally(() => { if (downloading === stop) downloading = undefined; });
}
/** Cancel Download (Windows): what came so far is kept, and Download Update goes on from there (工单 #291 #35). */
export function cancelDownload() {
  downloading?.abort();
}

/** The update feed, signed by the release key (.sig: openssl's DER signature), or an error. */
async function verifyFeed(body: string) {
  const res = await net.fetch(`${feedURL}.sig`, { cache: "no-store", signal: AbortSignal.timeout(30_000) });
  if (!res.ok) throw new Error(`${feedURL}.sig: HTTP ${res.status}`);
  if (!verify("sha256", Buffer.from(body), __AIDE_RELEASE_PUBKEY__, Buffer.from(await res.arrayBuffer()))) {
    throw new Error("The update feed is not signed by the release key");
  }
}

/**
 * Downloads the Windows feed's package into a folder of its own, with its
 * RELEASES, as Squirrel reads an update from a folder; its hash must be
 * the feed's. It says how far it is (工单 #291 #35); a download that stops (no
 * byte for stallAfter, the owner's Cancel, the network) keeps what came, and the
 * next one asks the server for the rest (Range), for the same package only.
 */
const stallAfter = 60_000;
async function downloadPackage(signal: AbortSignal): Promise<string> {
  const p = windowsPackage;
  const name = p?.releases.split(/\s+/)[1];
  if (!p || !name || !/^[\w.-]+\.nupkg$/.test(name)) throw new Error("Invalid update feed: package is missing");
  const dir = path.join(app.getPath("userData"), "update");
  const pkgPath = path.join(dir, name);
  const partial = `${pkgPath}.partial`;
  const partialOf = `${partial}.json`;
  // What came of this very package before is kept; anything else in the folder goes.
  let offset = 0;
  try {
    const was = JSON.parse(fs.readFileSync(partialOf, "utf8"));
    if (was?.url === p.url && was?.sha256 === p.sha256) offset = fs.statSync(partial).size;
  } catch { /* nothing to go on from */ }
  for (const f of fs.existsSync(dir) ? fs.readdirSync(dir) : []) {
    if (offset > 0 && (f === path.basename(partial) || f === path.basename(partialOf))) continue;
    fs.rmSync(path.join(dir, f), { recursive: true, force: true });
  }
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(partialOf, JSON.stringify({ url: p.url, sha256: p.sha256 }));

  // No total time limit: the download fails only when nothing comes for stallAfter.
  const stalled = new AbortController();
  let stall: NodeJS.Timeout | undefined;
  const wait = () => { clearTimeout(stall); stall = setTimeout(() => stalled.abort(new Error(`${p.url}: no data for ${stallAfter / 1000} s`)), stallAfter); };
  const both = AbortSignal.any([signal, stalled.signal]);
  try {
    wait();
    let res = await net.fetch(p.url, { cache: "no-store", signal: both, headers: offset > 0 ? { Range: `bytes=${offset}-` } : undefined });
    let { resume, total } = resumedFrom(offset, res.status, res.headers.get("content-range"), res.headers.get("content-length"));
    if (offset > 0 && !resume && res.status !== 200) {
      // The server would not go on from there (another range, 416): the whole package again.
      void res.body?.cancel();
      offset = 0;
      res = await net.fetch(p.url, { cache: "no-store", signal: both });
      ({ resume, total } = resumedFrom(0, res.status, null, res.headers.get("content-length")));
    }
    if (!res.ok || !res.body) throw new Error(`${p.url}: HTTP ${res.status}`);
    const hash = createHash("sha256");
    let received = 0;
    if (resume) {
      for await (const chunk of fs.createReadStream(partial)) hash.update(chunk as Buffer);
      received = offset;
    }
    let told = 0;
    const tell = (force = false) => {
      const now = Date.now();
      if (!force && now - told < 300) return;
      told = now;
      apply({ type: "progress", received, total, cancellable: true });
    };
    tell(true);
    const count = new Transform({
      transform(chunk: Buffer, _enc, done) {
        wait();
        hash.update(chunk);
        received += chunk.length;
        tell();
        done(null, chunk);
      },
    });
    const body = Readable.fromWeb(res.body as import("node:stream/web").ReadableStream);
    await pipeline(body, count, fs.createWriteStream(partial, { flags: resume ? "a" : "w" }), { signal: both });
    tell(true);
    if (hash.digest("hex") !== p.sha256) {
      fs.rmSync(partial, { force: true });
      throw new Error(`${p.url}: not the package the feed names`);
    }
  } catch (e) {
    throw stalled.signal.aborted && !signal.aborted ? stalled.signal.reason : e;
  } finally {
    clearTimeout(stall);
  }
  fs.renameSync(partial, pkgPath);
  fs.rmSync(partialOf, { force: true });
  fs.writeFileSync(path.join(dir, "RELEASES"), p.releases);
  return dir;
}
export function download() {
  if (update.state !== "available") return;
  // Not one this app can install (an ad hoc Mac release): its disk image, to install by hand; the state stays.
  if (macDiskImage) {
    if (macDiskImage.startsWith("https://")) void shell.openExternal(macDiskImage);
    return;
  }
  clearTimeout(timer);
  apply({ type: "download" });
  startDownload();
}
export function openUpdates(manual = false) {
  showUpdates();
  if (manual || update.state === "idle") void check();
}
/** Recheck the live guard even when Restart to Update came from a native menu. */
export function install() {
  if (update.state !== "ready") return;
  autoUpdater.quitAndInstall();
}

/**
 * Windows (工单 #128): the downloaded version starts by itself once the owner is away from the app and nothing runs
 * here (updateWhileAway); the new version then restarts aided on its programs (restartStaleDaemon).
 */
function whileAway() {
  // Test builds, which read a feed of the test's (check-windows-update.ps1), don't wait for the owner to go away.
  const away = __AIDE_UPDATE_FEED__ ? 0 : awayBeforeUpdate;
  let lastShown = Date.now();
  const look = setInterval(() => {
    const now = Date.now();
    const shown = BrowserWindow.getAllWindows().some((w) => w.isVisible());
    // A window left open on a computer nobody uses is no one looking.
    if (shown && powerMonitor.getSystemIdleTime() * 1000 < away) lastShown = now;
    if (!updateWhileAway(update, lastShown, localBusy(), now, away)) return;
    clearInterval(look);
    if (platform.restartToUpdateQuietly(!!mainWindow()?.isVisible())) app.quit();
  }, 60_000);
}

// --- aided after an update ---

// aided is a LaunchAgent and keeps running while the app is replaced,
// so a new app may find the previous version's daemon: restart it, once,
// to run the binary and plist now in the bundle. Not during a turn on this Mac: the
// restart would end it (the sessions themselves survive), so it waits for
// them to finish. It looks again 30 s after first seeing the old version,
// once the app has heard about the sessions too.
let daemonRestart: "no" | "soon" | "done" = "no";

/** A session on this computer is queued, preparing, running or waiting for an answer: a restart of aided would stop it. */
function localBusy(): boolean {
  const st = world.status;
  return !!st && world.sessions.some(
    (s) =>
      s.machineId === st.localMachineId &&
      [SessionStatus.QUEUED, SessionStatus.PREPARING, SessionStatus.RUNNING, SessionStatus.WAITING_INPUT].includes(s.status),
  );
}

function staleDaemon(): string | undefined {
  const st = world.status;
  if (!st?.version || st.version === app.getVersion()) return undefined;
  return localBusy() ? undefined : st.version;
}

function restartStaleDaemon() {
  if (daemonRestart !== "no" || !staleDaemon()) return;
  daemonRestart = "soon";
  setTimeout(() => {
    const v = staleDaemon();
    if (v) platform.restartDaemon(`aided ${v} with Aide ${app.getVersion()}`);
    daemonRestart = v ? "done" : "no";
  }, 30_000);
}

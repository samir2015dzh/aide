import { language } from "@aide/core";
import { app, BrowserWindow, screen, shell, type WebContents } from "electron";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { i18n } from "../shared/i18n";
import { platform } from "./platform";
import { placeOnDisplays, type Placement } from "./windowPlace";

export const origin = "app://aide";
export const devURL = !app.isPackaged ? process.env.ELECTRON_RENDERER_URL : undefined;

let main: BrowserWindow | undefined;
let settings: BrowserWindow | undefined;
const auxiliary = new Map<string, BrowserWindow>();
// The window opens at the size it had last time (the main window's on a
// first start, as most starts are), its page loading in the middle, so it
// seldom changes size.
let mode: "onboarding" | "main" | undefined;
const modeFile = () => path.join(app.getPath("userData"), "window.json");

/** What window.json keeps: the mode, and (工单 #291 #56) the main window's place, size and whether it was maximised. */
function kept(): { mode?: unknown; main?: unknown } {
  try {
    const k = JSON.parse(fs.readFileSync(modeFile(), "utf8"));
    return k && typeof k === "object" ? k : {};
  } catch {
    return {};
  }
}

function keep(patch: { mode?: "onboarding" | "main"; main?: Placement }) {
  try {
    fs.writeFileSync(modeFile(), JSON.stringify({ ...kept(), ...patch }));
  } catch {} // it opens at the main window's size next time
}

function lastMode(): "onboarding" | "main" {
  return kept().mode === "onboarding" ? "onboarding" : "main";
}

const sizes = {
  onboarding: { width: 720, height: 660, minWidth: 720, minHeight: 600 },
  // The conversation alone at the least (conversationMin, renderer layout.ts: 工单 #291 #56); the info card and the
  // sidebar give way before.
  main: { width: 1240, height: 800, minWidth: 560, minHeight: 620 },
};

/** Is url one of our own pages (the only pages that may call the main process)? */
export function ours(url: string): boolean {
  return url.startsWith(origin + "/") || (devURL !== undefined && url.startsWith(devURL));
}

/** The main window's page, or another window's by its hash (renderer/src/window.tsx). */
function page(hash = ""): string {
  return `${devURL ?? origin}/${hash ? "window" : "index"}.html${hash}`;
}

function secure(win: BrowserWindow) {
  const wc = win.webContents;
  // Nothing but our own pages, ever; links open in the browser.
  wc.on("will-navigate", (e, url) => {
    if (!ours(url)) e.preventDefault();
  });
  wc.setWindowOpenHandler(({ url }) => {
    try {
      const u = new URL(url);
      if (u.protocol === "https:" || u.protocol === "http:") void shell.openExternal(u.toString());
    } catch {}
    return { action: "deny" };
  });
  // Its titles go grey while another window has the focus, as macOS titles do.
  const focus = () => {
    if (!win.isDestroyed() && !wc.isDestroyed()) wc.send("window-focus", win.isFocused());
  };
  win.on("focus", focus);
  win.on("blur", focus);
  wc.on("did-finish-load", focus);
}

function webPreferences() {
  return {
    preload: path.join(import.meta.dirname, "../preload/index.cjs"),
    sandbox: true,
    contextIsolation: true,
    nodeIntegration: false,
    spellcheck: false,
    additionalArguments: [`--aide-user=${os.userInfo().username}`, `--aide-version=${app.getVersion()}`, `--aide-lang=${language()}`, `--aide-material=${platform.material ? 1 : 0}`],
  };
}

export function mainWindow(): BrowserWindow | undefined {
  return main;
}

export function showMain(): BrowserWindow {
  if (main && !main.isDestroyed()) {
    main.show();
    main.focus();
    return main;
  }
  mode ??= lastMode();
  // Where it was last time, when that is still on a display (工单 #291 #56).
  const s = sizes[mode];
  const placed = mode === "main" ? placeOnDisplays(kept().main, screen.getAllDisplays().map((d) => d.workArea), { width: s.minWidth, height: s.minHeight }) : undefined;
  main = new BrowserWindow({
    ...s,
    ...placed?.bounds,
    show: false,
    title: "Aide",
    ...platform.frame(mode),
    webPreferences: webPreferences(),
  });
  secure(main);
  main.once("ready-to-show", () => {
    if (!main || main.isDestroyed()) return;
    if (placed?.maximized) main.maximize();
    main.show();
  });
  rememberPlace(main);
  main.on("closed", () => (main = undefined));
  main.loadURL(page());
  return main;
}

/** The compact first-run window, or the main window (grown in place, animated). */
export function setMode(m: "onboarding" | "main") {
  if (m === mode) return;
  mode = m;
  keep({ mode });
  if (!main || main.isDestroyed()) return;
  const s = sizes[m];
  platform.placeButtons(main, m);
  const b = main.getBounds();
  const area = screen.getDisplayMatching(b).workArea;
  const width = Math.min(s.width, area.width);
  const height = Math.min(s.height, area.height);
  const x = Math.round(Math.min(Math.max(area.x, b.x + (b.width - width) / 2), area.x + area.width - width));
  const y = Math.round(Math.min(Math.max(area.y, b.y + (b.height - height) / 2), area.y + area.height - height));
  main.setMinimumSize(Math.min(s.minWidth, width), Math.min(s.minHeight, height));
  platform.grow(main, { x, y, width, height });
}

/**
 * Keeps the main window's place as it is moved, sized, maximised and closed (工单 #291 #56): its place before it was
 * maximised, and whether it was. Only the main window's: the first run's has its own size. Full screen keeps the place
 * it had before.
 */
function rememberPlace(win: BrowserWindow) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const save = () => {
    clearTimeout(timer);
    if (win.isDestroyed() || mode !== "main" || win.isFullScreen() || win.isMinimized()) return;
    keep({ main: { bounds: win.getNormalBounds(), maximized: win.isMaximized() } });
  };
  const soon = () => {
    clearTimeout(timer);
    timer = setTimeout(save, 500);
  };
  win.on("resize", soon);
  win.on("move", soon);
  win.on("maximize", soon);
  win.on("unmaximize", soon);
  win.on("close", save);
}

/**
 * The menu bar panel: a small borderless window of the menu material under
 * the menu bar icon (main/tray.ts places, shows and hides it). It never
 * takes the Dock icon or the app's activation.
 */
export function trayPanel(): BrowserWindow {
  const win = new BrowserWindow({
    width: 268,
    height: 190,
    show: false,
    frame: false,
    resizable: false,
    movable: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    ...platform.frame("panel"),
    webPreferences: webPreferences(),
  });
  secure(win);
  win.loadURL(page("#tray"));
  return win;
}

export const settingsVisible = () => !!settings && !settings.isDestroyed() && settings.isVisible();

export function showSettings(tab?: string) {
  if (settings && !settings.isDestroyed()) {
    if (tab && !settings.webContents.isDestroyed()) settings.webContents.send("settings-tab", tab);
    settings.show();
    settings.focus();
    return;
  }
  settings = new BrowserWindow({
    // Wide enough for the sidebar as designed (280) beside a page that reads (工单 #291 #58); narrower, it is 220.
    width: 900,
    height: 620,
    minWidth: 720,
    minHeight: 480,
    show: false,
    title: i18n.t("main:settingsWindow"),
    // As the main window's frame.
    ...platform.frame("settings"),
    // A Mac's settings window has no minimize; a Windows window beside the main one has what it has (工单 #140 P30).
    minimizable: platform.token === "win",
    fullscreenable: false,
    webPreferences: webPreferences(),
  });
  secure(settings);
  settings.once("ready-to-show", () => {
    if (settings && !settings.isDestroyed()) settings.show();
  });
  settings.on("closed", () => (settings = undefined));
  settings.loadURL(page(`#settings${tab ? "/" + tab : ""}`));
}

function showAuxiliary(route: "updates" | "about" | "whats-new", title: string) {
  const existing = auxiliary.get(route);
  // One closing is no window to show: its page goes before its "closed", which takes it from the map.
  if (existing && !existing.isDestroyed() && !existing.webContents.isDestroyed()) { existing.show(); existing.focus(); return; }
  const win = new BrowserWindow({
    width: 560, height: 360, minWidth: 440, minHeight: route === "about" ? 340 : 280,
    show: false, title, minimizable: false, fullscreenable: false,
    ...platform.frame("auxiliary"), webPreferences: webPreferences(),
  });
  auxiliary.set(route, win);
  secure(win);
  win.once("ready-to-show", () => {
    if (!win.isDestroyed()) win.show();
  });
  // A window opened meanwhile, in place of this one closing, keeps its place.
  win.on("closed", () => auxiliary.get(route) === win && auxiliary.delete(route));
  win.loadURL(page(`#${route}`));
}
export const showUpdates = () => showAuxiliary("updates", i18n.t("updates:title"));
export const showAbout = () => showAuxiliary("about", i18n.t("main:menu.app.about"));
export const showWhatsNew = () => showAuxiliary("whats-new", i18n.t("updates:whatsNew"));

/** Only the update and release history windows can fit themselves; longer notes scroll. */
export function sizeUpdates(sender: WebContents, height: unknown) {
  const win = [auxiliary.get("updates"), auxiliary.get("whats-new")].find((w) => w && !w.isDestroyed() && w.webContents === sender);
  if (!win || typeof height !== "number" || !Number.isFinite(height) || height <= 0) return;
  const bounds = win.getBounds();
  const area = screen.getDisplayMatching(bounds).workArea;
  const frame = bounds.height - win.getContentBounds().height;
  const maximum = area.height - 42;
  const next = Math.min(maximum, Math.max(280, Math.ceil(height) + frame));
  if (bounds.height === next) return;
  const y = Math.max(area.y + 21, Math.min(bounds.y, area.y + area.height - next - 21));
  win.setBounds({ height: next, y });
}

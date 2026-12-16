import { createdDate, isActive, needsAttention, updatedDate } from "@aide/core";
import { SessionStatus, type Session } from "@aide/proto/session";
import { app, BrowserWindow, ipcMain, Menu, nativeImage, nativeTheme, screen, Tray, type NativeImage } from "electron";
import glyph1x from "../../resources/menuBarIconTemplate.png?inline";
import glyph2x from "../../resources/menuBarIconTemplate@2x.png?inline";
import type { TrayAction, TrayView } from "../shared/bridge";
import { i18n } from "../shared/i18n";
import { command } from "./ipc";
import { preferences, world, worldListeners } from "./notify";
import { platform } from "./platform";
import { install, openUpdates, updateInfo, updateListeners } from "./updater";
import { ours, showMain, showSettings, trayPanel } from "./windows";

// The menu bar extra: a panel under the icon with how many sessions need the
// owner and how many run, whether agents can reach this Mac, settings and
// quit, also while no window is open. On Windows a click on the notification
// area's icon opens the main window itself, with no panel first (the owner,
// 2026-12-16: the panel was one more step to the window, and the window says
// all it said), and a right click opens a short menu (docs/windows.md §5.2).

const mac = platform.token === "mac";
let tray: Tray | undefined;
let panel: BrowserWindow | undefined;
let shownIcon = "";
// Set while the panel's window is made (it is announced before panel is assigned).
let makingPanel = false;
// Its renderer goes 30 s after it is hidden: opened again soon it shows at once, idle it costs nothing.
let closing: NodeJS.Timeout | undefined;
// When it last hid on losing the focus: on Windows a click on the icon takes the focus first.
let blurredAt = 0;

export function showTray() {
  tray = new Tray(icon(false, true));
  tray.setToolTip("Aide");
  tray.on("click", mac ? toggle : () => showMain());
  tray.on("right-click", mac ? toggle : () => tray?.popUpContextMenu(contextMenu()));
  // Windows: the icon in the taskbar's colours, light or dark.
  if (!mac) nativeTheme.on("updated", () => ((shownIcon = "*"), update()));
  update();
  worldListeners.add(update);
  updateListeners.add(update);
  ipcMain.handle("tray-view", (e) => (e.senderFrame && ours(e.senderFrame.url) ? view() : null));
  ipcMain.on("tray-action", (e, a: TrayAction) => panel && !panel.isDestroyed() && e.sender === panel.webContents && act(a));
  ipcMain.on("tray-size", (e, h: unknown) => {
    if (!panel || panel.isDestroyed() || e.sender !== panel.webContents || typeof h !== "number" || h <= 0 || h >= 600) return;
    panel.setSize(268, Math.ceil(h));
    if (panel.isVisible()) place(panel);
  });
  // With no window open the app lives in the menu bar only (Open Aide at login, in the menu bar only). The panel doesn't count.
  const watch = (w: BrowserWindow) =>
    w.on("closed", () => BrowserWindow.getAllWindows().every((x) => x === w || x === panel) && app.dock?.hide());
  BrowserWindow.getAllWindows().forEach(watch);
  app.on("browser-window-created", (_, w) => {
    if (makingPanel) return;
    app.dock?.show();
    watch(w);
  });
  if (BrowserWindow.getAllWindows().length === 0) app.dock?.hide();
}

/** For tests: what the panel shows, whether it is open, and whether the icon shows its dot. */
export function trayState() {
  return { view: view(), open: !!panel && !panel.isDestroyed() && panel.isVisible(), badge: shownIcon.startsWith("dot"), panel: () => panel, toggle, menu: contextMenu, click: () => tray?.emit("click") };
}

let shownTip = "";
function update() {
  if (!tray) return;
  const v = view();
  // Its tooltip says how many wait on the owner (工单 #291 #43).
  const tip = v.attention > 0 ? i18n.t("main:tray.tooltip", { count: v.attention }) : "Aide";
  if (tip !== shownTip) {
    tray.setToolTip(tip);
    shownTip = tip;
  }
  const badge = preferences().menuBadge && v.attention > 0;
  const key = `${badge ? "dot" : ""}${v.state === "ok" ? "" : "faded"}`;
  if (key !== shownIcon) {
    tray.setImage(icon(badge, v.state !== "ok"));
    shownIcon = key;
  }
  if (panel && !panel.isDestroyed() && !panel.webContents.isDestroyed()) panel.webContents.send("tray-view", v);
}

const live = (s: Session) => s.status !== SessionStatus.ARCHIVED;

/** What needs the owner: questions first, then failures, the newest first. */
function attention(): Session[] {
  const question = (s: Session) => (s.status === SessionStatus.WAITING_INPUT ? 0 : 1);
  return world.sessions
    .filter((s) => live(s) && needsAttention(s))
    .sort((a, b) => question(a) - question(b) || updatedDate(b).getTime() - updatedDate(a).getTime());
}

/** What runs, the latest started first. */
function running(): Session[] {
  return world.sessions.filter((s) => live(s) && !needsAttention(s) && isActive(s)).sort((a, b) => createdDate(b).getTime() - createdDate(a).getTime());
}

function view(): TrayView {
  const st = world.status;
  const u = updateInfo().update;
  return {
    state: !st ? "daemon" : ((!st.initialized && !st.machineOnly) || st.signedOut || st.removed) ? "setup" : st.relayConnected ? "ok" : "down",
    online: world.machines.filter((m) => m.online).length,
    attention: attention().length,
    running: running().length,
    update: u.state === "ready" ? u.version : "",
  };
}

/** Opens the panel under the icon, or closes it. It closes by itself when it loses focus. */
function toggle() {
  if (!tray) return;
  if (!panel || panel.isDestroyed()) {
    makingPanel = true;
    panel = trayPanel();
    makingPanel = false;
    panel.on("blur", () => {
      if (!panel || panel.isDestroyed() || !panel.isVisible()) return; // hidden by a button of its own
      blurredAt = Date.now();
      panel.hide();
    });
    panel.on("hide", () => {
      closing = setTimeout(() => {
        if (panel && !panel.isDestroyed()) panel.destroy();
      }, 30_000);
    });
    panel.on("closed", () => (panel = undefined));
    // Esc closes it, as a menu (工单 #291 #43).
    panel.webContents.on("before-input-event", (_e, input) => {
      if (input.type === "keyDown" && input.key === "Escape" && panel && !panel.isDestroyed() && panel.isVisible()) panel.hide();
    });
  }
  if (panel.isVisible()) return panel.hide();
  if (!mac && Date.now() - blurredAt < 300) return; // the click on the icon that just closed it
  clearTimeout(closing);
  place(panel);
  if (!panel.webContents.isDestroyed()) panel.webContents.send("tray-view", view());
  panel.show();
}

/** Under the icon in a menu bar at the top of the screen, above it in a taskbar at the bottom. */
function place(p: BrowserWindow) {
  if (!tray || p.isDestroyed()) return;
  let b = tray.getBounds();
  // An icon hidden in the taskbar's overflow has no place of its own: where the click was.
  if (b.width === 0) b = { ...screen.getCursorScreenPoint(), width: 0, height: 0 };
  const area = screen.getDisplayMatching(b).workArea;
  const { width, height } = p.getBounds();
  const x = Math.round(Math.min(Math.max(area.x + 8, b.x + b.width / 2 - width / 2), area.x + area.width - width - 8));
  const below = b.y < area.y + area.height / 2;
  p.setPosition(x, Math.round(below ? b.y + b.height + 5 : Math.min(b.y, area.y + area.height) - height - 8));
}

/** Windows: the icon's right click. Check for Updates… takes the main menu's path (工单 #116). */
function contextMenu(): Menu {
  const ready = updateInfo().update.state === "ready";
  return Menu.buildFromTemplate([
    { id: "open", label: i18n.t("main:tray.open"), click: () => showMain() },
    { id: "settings", label: i18n.t("main:menu.settings"), click: () => showSettings() },
    { id: "checkForUpdates", label: i18n.t("main:menu.update.check"), click: () => openUpdates(true) },
    ...(ready ? [{ id: "installUpdate", label: i18n.t("main:menu.update.install"), click: install }] : []),
    { type: "separator" },
    { id: "quit", label: i18n.t("main:menu.app.quit"), click: () => app.quit() },
  ]);
}

function act(a: TrayAction) {
  if (panel && !panel.isDestroyed()) panel.hide();
  if (a === "attention") {
    // The sessions in the sidebar's order.
    const s = attention()[0];
    return s ? command(`open:${s.sessionId}`) : showMain();
  }
  if (a === "running") {
    const s = running()[0];
    return s ? command(`open:${s.sessionId}`) : showMain();
  }
  if (a === "open") return showMain();
  if (a === "settings") return showSettings();
  if (a === "install") return install();
  if (a === "quit") return app.quit();
}

// --- Images, drawn per pixel at 1x and 2x so their edges stay sharp ---

/** How much of a pixel (scale pixels per point) at d points from a circle's centre the circle of radius r covers. */
function cover(r: number, d: number, scale: number): number {
  return Math.min(1, Math.max(0, (r - d) * scale + 0.5));
}

/**
 * The brand's menu bar template (brand/macos/MenuBarIconTemplate.svg, as
 * PNGs). Not connected: 40% opacity. Something waits on the owner: a dot,
 * bottom right, with a gap that keeps it apart from the beam beneath.
 * macOS colours a template itself, the dot too; on Windows the mark is
 * white on a dark taskbar and black on a light one, and the dot is
 * Fluent's attention yellow, #ffb900 (工单 #291 #43; it was Apple's orange), so it
 * reads as a state, not as part of the mark.
 */
function icon(badge: boolean, faded: boolean): NativeImage {
  const dark = !mac && nativeTheme.shouldUseDarkColorsForSystemIntegratedUI;
  const ink = dark ? [255, 255, 255] : [0, 0, 0];
  const dot = mac ? ink : [0xff, 0xb9, 0x00];
  const img = nativeImage.createEmpty();
  [glyph1x, glyph2x].forEach((url, i) => {
    const scale = i + 1;
    const png = nativeImage.createFromDataURL(url);
    const { width, height } = png.getSize();
    const px = png.toBitmap();
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const k = (y * width + x) * 4;
        let a = (px[k + 3] / 255) * (faded ? 0.4 : 1);
        let b = 0;
        if (badge) {
          const d = Math.hypot((x + 0.5) / scale - 15.25, (y + 0.5) / scale - 15.25);
          a *= 1 - cover(3.45, d, scale);
          b = cover(2.25, d, scale);
        }
        // The dot over the mark; the bitmap is BGRA with premultiplied alpha.
        const m = a * (1 - b);
        const c = (j: number) => Math.round((dot[j] * b + ink[j] * m));
        px.set([c(2), c(1), c(0), Math.round((b + m) * 255)], k);
      }
    }
    img.addRepresentation({ scaleFactor: scale, width, height, buffer: px });
  });
  if (mac) img.setTemplateImage(true);
  return img;
}

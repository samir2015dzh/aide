import { app, BrowserWindow, dialog, ipcMain, Menu, shell, type IpcMainEvent, type IpcMainInvokeEvent, type WebContents } from "electron";
import path from "node:path";
import type { Command, MenuItem, MenuState, Preferences, TerminalCommand } from "../shared/bridge";
import { openableOutside } from "../shared/claudeDesktop";
import { preferences, setPreferences, setRoomOpen, setSessionOpen } from "./notify";
import { openDaemonLogs, restartDaemonWithProbe } from "./daemonRestart";
import { openableFolder } from "./folders";
import { platform } from "./platform";
import { errorMessage, takeLinks } from "./links";
import { linkBack, linkDown, linkLog } from "./linklog";
import { cancelDownload, catchUp, check, download, install, openUpdates, releaseNotes, setAutoDownload, snooze, updateInfo } from "./updater";
import { mainWindow, ours, setMode, showMain, showSettings, showWhatsNew, sizeUpdates } from "./windows";

// The page's requests to the main process (see shared/bridge.ts). Each
// handler checks the request comes from one of our own pages.
function trusted(e: IpcMainEvent | IpcMainInvokeEvent): boolean {
  return !!e.senderFrame && ours(e.senderFrame.url);
}

const noMenuState: MenuState = { main: false, session: null, sidebar: true, undo: false };
let menuState = noMenuState;
export const currentMenuState = () => menuState;
export const menuStateListeners = new Set<() => void>();
const reporting = new WeakSet<WebContents>();
let pending: Command | undefined;

/**
 * Hands a command to the main window's page (app menu, menu bar,
 * notifications), opening the window first if needed; a page still loading
 * gets it once it reports its menu state.
 */
export function command(c: Command) {
  const win = showMain();
  if (menuState.main && !win.isDestroyed() && !win.webContents.isDestroyed()) win.webContents.send("command", c);
  else pending = c;
}

// Commands run in a terminal, by key: the page never passes command text.
const terminalCommands: Record<TerminalCommand, string> = {
  codexLogin: "codex login",
  antigravityLogin: "aide agent login antigravity",
};

export function registerIPC() {
  ipcMain.on("open-settings", (e, tab?: string) => trusted(e) && showSettings(typeof tab === "string" ? tab : undefined));
  ipcMain.on("room-open", (e, id: unknown) => trusted(e) && setRoomOpen(typeof id === "string" ? id : ""));
  ipcMain.on("session-open", (e, id: unknown) => trusted(e) && setSessionOpen(typeof id === "string" ? id : "")); // 工单 #291 #42
  // From the settings window: the main window's search, narrowed to a grant or a machine; a session; DSH's own sessions; the Claude app's; a bot's page or settings.
  ipcMain.on("show-in-main", (e, f: { grant?: unknown; machine?: unknown; session?: unknown; dsh?: unknown; claude?: unknown; bot?: unknown; botSettings?: unknown }) => {
    if (!trusted(e) || typeof f !== "object" || f === null) return;
    const c: Command | undefined =
      typeof f.grant === "string"
        ? `searchGrant:${f.grant}`
        : typeof f.machine === "string"
          ? `searchMachine:${f.machine}`
          : typeof f.session === "string"
            ? `open:${f.session}`
            : f.dsh === true
              ? "dsh"
              : f.claude === true
                ? "claude"
                : typeof f.bot === "string"
                  ? `bot:${f.bot}`
                  : typeof f.botSettings === "string"
                    ? `botSettings:${f.botSettings}`
                    : undefined;
    if (!c) return;
    command(c);
  });
  ipcMain.on("show-upgrade", (e) => trusted(e) && command("upgrade"));
  ipcMain.on("relaunch", (e) => {
    if (!trusted(e)) return;
    app.relaunch();
    app.quit();
  });
  ipcMain.on("window-mode", (e, m) => trusted(e) && (m === "onboarding" || m === "main") && setMode(m));
  ipcMain.on("open-external", (e, url: string) => {
    // A web page, the Claude desktop app itself (claude://, 工单 #118: it signs in only in its own window), or one of
    // Aide's Claude Code sessions in it (工单 #131).
    if (trusted(e) && openableOutside(url)) shell.openExternal(url);
  });
  ipcMain.on("menu-state", (e, s: MenuState) => {
    if (!trusted(e) || BrowserWindow.fromWebContents(e.sender) !== mainWindow()) return;
    // A closed window's page shows nothing any more.
    if (!reporting.has(e.sender)) {
      reporting.add(e.sender);
      e.sender.once("destroyed", () => {
        menuState = noMenuState;
        menuStateListeners.forEach((f) => f());
      });
    }
    menuState = s;
    if (s.main && pending) {
      e.sender.send("command", pending);
      pending = undefined;
    }
    menuStateListeners.forEach((f) => f());
  });
  ipcMain.handle("pick-directory", async (e) => {
    if (!trusted(e)) return null;
    const win = BrowserWindow.fromWebContents(e.sender);
    const r = await (win ? dialog.showOpenDialog(win, { properties: ["openDirectory", "createDirectory"] }) : dialog.showOpenDialog({ properties: ["openDirectory"] }));
    return r.canceled ? null : (r.filePaths[0] ?? null);
  });
  ipcMain.on("app-menu", (e, x: unknown, y: unknown) => {
    if (!trusted(e) || typeof x !== "number" || typeof y !== "number") return;
    Menu.getApplicationMenu()?.popup({ window: BrowserWindow.fromWebContents(e.sender) ?? undefined, x: Math.round(x), y: Math.round(y) });
  });
  // The composer's microphone (工单 #92): macOS's own dictation, as Edit › Start Dictation starts it, into the focused field.
  ipcMain.on("start-dictation", (e) => {
    if (trusted(e) && process.platform === "darwin") Menu.sendActionToFirstResponder("startDictation:");
  });
  ipcMain.handle("popup-menu", (e, items: MenuItem[]) => {
    if (!trusted(e) || !Array.isArray(items)) return null;
    return new Promise<string | null>((resolve) => {
      let chosen: string | null = null;
      const menu = Menu.buildFromTemplate(
        items.map((it) =>
          "separator" in it
            ? { type: "separator" as const }
            : { label: String(it.label), enabled: it.enabled !== false, type: it.checked === undefined ? ("normal" as const) : ("checkbox" as const), checked: it.checked, click: () => (chosen = it.id) },
        ),
      );
      menu.popup({ window: BrowserWindow.fromWebContents(e.sender) ?? undefined, callback: () => setTimeout(() => resolve(chosen)) });
    });
  });
  ipcMain.on("run-in-terminal", (e, c: TerminalCommand) => {
    if (trusted(e) && typeof c === "string" && Object.hasOwn(terminalCommands, c)) platform.runInTerminal(c, terminalCommands[c]);
  });

  // Asked by the page. Failures come back as { error } with a
  // message for the person (the preload throws it).
  const answer =
    <A extends unknown[], T>(f: (...a: A) => T | Promise<T>) =>
    async (e: IpcMainInvokeEvent, ...a: A) => {
      if (!trusted(e)) return { error: "not allowed" };
      try {
        return { value: await f(...a) };
      } catch (err) {
        return { error: errorMessage(err) };
      }
    };
  ipcMain.handle("computer-name", answer(platform.computerName));
  ipcMain.handle("take-links", answer(takeLinks));

  // Notifications, the menu bar and opening at login (main/notify.ts, main/platform).
  ipcMain.handle("preferences", (e) => (trusted(e) ? preferences() : null));
  ipcMain.handle("set-preferences", (e, p: Partial<Preferences>) => (trusted(e) && typeof p === "object" && p !== null ? setPreferences(p) : null));
  ipcMain.handle("login-item", (e) => (trusted(e) ? platform.loginItem() : null));
  ipcMain.handle("set-login-item", (e, on: unknown) => (trusted(e) && typeof on === "boolean" ? platform.setLoginItem(on) : null));
  ipcMain.handle("daemon-needs-approval", (e) => trusted(e) && platform.daemonNeedsApproval());
  ipcMain.handle("restart-daemon", (e) => (trusted(e) ? restartDaemonWithProbe() : { ok: false, reason: "not allowed", canOpenLogs: false }));
  ipcMain.on("open-daemon-logs", (e) => trusted(e) && openDaemonLogs());
  // The links' record (工单 #87): read by the settings' records page; a window's own watch breaking and coming back.
  ipcMain.handle("link-log", (e) => (trusted(e) ? linkLog() : []));
  ipcMain.on("link-event", (e, kind: unknown, why: unknown, detail: unknown) => {
    if (!trusted(e)) return;
    if (kind === "down") linkDown("aided", "window", why === "hung" ? "hung" : "lost", typeof detail === "string" ? detail.slice(0, 300) : undefined);
    if (kind === "back") linkBack("aided", "window");
  });
  ipcMain.on("open-login-items", (e) => trusted(e) && platform.openLoginItems());
  ipcMain.on("open-activity-monitor", (e) => trusted(e) && platform.openProcessMonitor());
  // A folder only, opened by the system's file browser or a terminal there: never a file or an app run.
  ipcMain.on("open-folder", (e, dir: unknown, to: unknown) => {
    if (trusted(e) && (to === "files" || to === "terminal") && openableFolder(dir)) platform.openFolder(path.normalize(dir), to);
  });
  // Only what erasing everything kept (aided's kept-worktrees), never any path the page names.
  ipcMain.on("reveal-kept-worktree", (e, p) => {
    if (trusted(e) && typeof p === "string" && path.isAbsolute(p) && path.normalize(p).split(path.sep).includes("kept-worktrees")) shell.showItemInFolder(path.normalize(p));
  });

  // Updates (main/updater.ts).
  ipcMain.on("open-updates", (e, manual) => trusted(e) && openUpdates(manual === true));
  ipcMain.on("update-window-height", (e, height: unknown) => trusted(e) && sizeUpdates(e.sender, height));
  ipcMain.on("open-whats-new", (e) => trusted(e) && showWhatsNew());
  ipcMain.handle("snooze-update", (e) => trusted(e) && snooze());
  ipcMain.on("updates-online", (e) => trusted(e) && catchUp());
  ipcMain.handle("update", (e) => (trusted(e) ? updateInfo() : null));
  ipcMain.handle("release-notes", (e) => (trusted(e) ? releaseNotes() : []));
  ipcMain.on("check-for-updates", (e) => trusted(e) && check());
  ipcMain.on("download-update", (e) => trusted(e) && download());
  ipcMain.on("cancel-update-download", (e) => trusted(e) && cancelDownload()); // 工单 #291 #35
  ipcMain.on("install-update", (e) => trusted(e) && install());
  ipcMain.handle("set-auto-download", (e, on: unknown) => (trusted(e) && typeof on === "boolean" ? setAutoDownload(on) : null));
}

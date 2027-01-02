import { app, shell } from "electron";
import { execFile } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import type { TerminalCommand } from "../../shared/bridge";
import { settleInApplications } from "../install";
import { testDataDir } from "../paths";
import type { Platform, WindowKind } from "./types";

// The installed app runs aided as a LaunchAgent (its plist in
// Contents/Library/LaunchAgents), so it keeps running when the app quits,
// and opens itself at login when the owner wants it to (Open Aide at login).
// Development and test runs do neither: they use a daemon of their own,
// and must not register the Electron binary to start at login. Nor does a
// packaged app pointed at another daemon (AIDE_DATA_DIR, as tests do).
const installed = app.isPackaged && process.platform === "darwin" && !process.env.AIDE_DATA_DIR && !process.env.DATA_DIR && !testDataDir;
const agent = { type: "agentService", serviceName: "com.aide.app.daemon.plist" } as const;
let devLoginItem = false;

// The CLIs that come with the Claude and ChatGPT (Codex) desktop apps, after
// the person's own PATH, as aided finds them: for those who have only the app.
const appCLIs = String.raw`path+=(~/Library/Application\ Support/Claude/claude-code/*/*/claude.app/Contents/MacOS/claude(Nn[-1]:h) {,~}/Applications/{ChatGPT.app/Contents/Resources/codex-cli/bin,Codex.app/Contents/Resources}/codex(N:h))`;

export const mac: Platform = {
  token: "mac",
  installed,
  material: true,
  noticeAnswers: process.platform === "darwin", // Linux runs as a Mac does, but its notifications take none

  /** The installed app runs from the Applications folder (install.ts). */
  settle() {
    return installed ? settleInApplications() : Promise.resolve(true);
  },

  installerEvent() {
    return false;
  },

  registerLinks() {
    if (app.isPackaged) app.setAsDefaultProtocolClient("aide");
  },

  registerDaemon() {
    if (installed) app.setLoginItemSettings({ ...agent, openAtLogin: true });
  },

  restartToUpdateQuietly() {
    return false;
  },

  ensureDaemon() {
    if (installed) app.setLoginItemSettings({ ...agent, openAtLogin: true });
  },

  /**
   * Restarts the LaunchAgent from the bundle, plist included. launchd keeps a job as it
   * loaded it: a kickstart would run the new binary under the old plist. Booting the job
   * out (SIGTERM) leaves it registered and allowed, and registering again loads the plist.
   * Registering blocks until the old process has exited, so that waits for its exit.
   */
  restartDaemon(why) {
    if (!installed) return;
    console.warn(`restarting aided: ${why}`);
    const job = `gui/${process.getuid?.()}/com.aide.app.daemon`;
    const deadline = Date.now() + 15_000; // launchd kills it 5 s after the SIGTERM
    const whenGone = () => execFile("launchctl", ["print", job], (notLoaded) => {
      if (notLoaded) app.setLoginItemSettings({ ...agent, openAtLogin: true });
      else if (Date.now() < deadline) setTimeout(whenGone, 200);
      else execFile("launchctl", ["kickstart", "-k", job], (err) => err && console.warn("restarting aided:", err));
    });
    execFile("launchctl", ["bootout", job], (err) => {
      if (err) console.warn("restarting aided:", err);
      whenGone();
    });
  },

  async restartDaemonNow(why) {
    if (!installed) throw new Error("Development mode daemon is managed externally");
    if (mac.daemonNeedsApproval()) throw new Error("Background service requires approval in System Settings › Login Items");
    console.warn(`restarting aided (on demand): ${why}`);
    const run = promisify(execFile);
    const job = `gui/${process.getuid?.()}/com.aide.app.daemon`;
    try {
      await run("launchctl", ["bootout", job], { timeout: 10_000 });
    } catch (e) {
      // Not loaded yet is normal when the service is already stopped.
      console.warn("bootout aided:", e);
    }
    const deadline = Date.now() + 8_000;
    while (Date.now() < deadline) {
      try {
        await run("launchctl", ["print", job], { timeout: 2_000 });
        await new Promise((r) => setTimeout(r, 200));
      } catch {
        app.setLoginItemSettings({ ...agent, openAtLogin: true });
        return;
      }
    }
    await run("launchctl", ["kickstart", "-k", job], { timeout: 10_000 });
  },

  /** The owner turned aided off in System Settings › Login Items (or never allowed it): it does not run until they do. */
  daemonNeedsApproval() {
    return installed && app.getLoginItemSettings(agent).status === "requires-approval";
  },

  loginItem() {
    if (!installed) return { on: devLoginItem, needsApproval: false };
    const { status } = app.getLoginItemSettings({ type: "mainAppService" });
    return { on: status === "enabled" || status === "requires-approval", needsApproval: status === "requires-approval" };
  },

  setLoginItem(on) {
    if (installed) app.setLoginItemSettings({ type: "mainAppService", openAtLogin: on });
    else devLoginItem = on;
    return mac.loginItem();
  },

  /** Opened at login: the app starts in the menu bar only, without its window. */
  openedAtLogin() {
    return installed && app.getLoginItemSettings().wasOpenedAtLogin;
  },

  openLoginItems() {
    shell.openExternal("x-apple.systempreferences:com.apple.LoginItems-Settings.extension");
  },


  runInTerminal(c: TerminalCommand, command: string) {
    if (c === "antigravityLogin" && app.isPackaged) {
      const bin = path.join(process.resourcesPath, "..", "Helpers", "aide");
      command = `'${bin.replaceAll("'", "'\\''")}' agent login antigravity`;
    }
    // A .command file opens in Terminal and runs there, in the person's login shell.
    const dir = path.join(os.homedir(), "Library", "Caches", "Aide");
    fs.mkdirSync(dir, { recursive: true });
    const file = path.join(dir, `${c}.command`);
    fs.writeFileSync(file, `#!/bin/zsh -l\n${appCLIs}\n${command}\n`, { mode: 0o700 });
    shell.openPath(file);
  },

  openFolder(dir, to) {
    if (fs.statSync(dir, { throwIfNoEntry: false })?.isDirectory()) execFile("open", ["-a", to === "files" ? "Finder" : "Terminal", dir]);
  },

  openProcessMonitor() {
    void shell.openPath("/System/Applications/Utilities/Activity Monitor.app");
  },

  async computerName() {
    try {
      const { stdout } = await promisify(execFile)("/usr/sbin/scutil", ["--get", "ComputerName"]);
      if (stdout.trim()) return stdout.trim();
    } catch {
      // Fall back to the host name.
    }
    return os.hostname().replace(/\.local$/, "");
  },

  frame(kind: WindowKind) {
    switch (kind) {
      case "panel":
        return { type: "panel", vibrancy: "popover", visualEffectState: "active", backgroundColor: "#00000000" };
      case "auxiliary":
        return { titleBarStyle: "hiddenInset", trafficLightPosition: { x: 12, y: 15 } };
      default:
        // The lights on the middle of the 40 px top band (--size-titlebar: the main window's title bar, the settings'
        // top), 14 high from y 13 (审计 B: they stayed at the old 44 px band's y 15, 2 px below the band's own buttons);
        // the sidebar's material showing through (the content is opaque).
        return {
          titleBarStyle: "hiddenInset",
          trafficLightPosition: kind === "onboarding" ? { x: 24, y: 24 } : { x: 12, y: 13 },
          vibrancy: "sidebar",
          visualEffectState: "followWindow",
          backgroundColor: "#00000000",
        };
    }
  },

  placeButtons(win, kind) {
    // The traffic lights sit on the middle of the main window's 40 px top band.
    win.setWindowButtonPosition(kind === "main" ? { x: 12, y: 13 } : { x: 24, y: 24 });
  },

  grow(win, bounds) {
    win.setBounds(bounds, true);
  },
};

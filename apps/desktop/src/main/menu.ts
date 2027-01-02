import { app, BrowserWindow, dialog, Menu, shell, type MenuItemConstructorOptions } from "electron";
import type { Command } from "../shared/bridge";
import { i18n } from "../shared/i18n";
import { keys, platformKeys, withAccessKey } from "../shared/keys";
import { command, currentMenuState, menuStateListeners } from "./ipc";
import { world, worldListeners } from "./notify";
import { platform } from "./platform";
import { install, openUpdates, updateInfo, updateListeners } from "./updater";
import { mainWindow, settingsVisible, showMain, showSettings, showAbout, showWhatsNew } from "./windows";

// The app menu. Its items are the page's commands (handled by
// renderer/src/commands.ts); what they enable and check follows what the
// page reports (MenuState). Every item that tests click has an id.
//
// Windows: the same menu, for its shortcuts, but the windows' menu bar
// stays hidden, since the caption buttons take the top band and the page
// has every action; the sidebar's menu button shows the whole menu.

const mac = platform.token === "mac";

/** Alt-letter keys on Windows' menus (工单 #291 #55); macOS has none. */
const accessKey = (label: string, key: string) => (mac ? label : withAccessKey(label, key));

export function setAppMenu() {
  build();
  menuStateListeners.add(build);
  updateListeners.add(build);
  worldListeners.add(() => ready() !== builtReady && build());
  app.on("browser-window-created", (_e, w) => {
    if (!mac) w.setMenuBarVisibility(false);
    // The window menu checks the open windows.
    const rebuild = () => setImmediate(build);
    w.on("show", rebuild);
    w.on("hide", rebuild);
    w.on("closed", rebuild);
    rebuild();
  });
}

let builtReady = false;

function build() {
  builtReady = ready();
  Menu.setApplicationMenu(Menu.buildFromTemplate(template()));
}

/** Past the first run: the main window's commands work (opening it when it is closed). */
function ready(): boolean {
  const st = world.status;
  return currentMenuState().main || ((st?.initialized === true || st?.machineOnly === true) && !st?.signedOut && !st?.removed);
}

function template(): MenuItemConstructorOptions[] {
  const t = i18n.getFixedT(null, "main", "menu");
  const st = currentMenuState();
  const s = st.session;
  const main = ready();
  // What only a trusted device does (a machine only approves nothing).
  const owner = main && world.status?.machineOnly !== true;
  const sep = { type: "separator" } as const;
  // Checkbox items flip themselves when clicked: rebuilt, they show the page's state again.
  const item = (id: string, label: string, c: Command, enabled: boolean, more: MenuItemConstructorOptions = {}): MenuItemConstructorOptions => ({
    id,
    label,
    enabled,
    click: () => {
      command(c);
      setImmediate(build);
    },
    ...more,
  });
  const settings: MenuItemConstructorOptions = { id: "settings", label: t("settings"), accelerator: "CmdOrCtrl+,", enabled: main, click: () => showSettings() };
  const settingsOpen = settingsVisible();
  const u = updateInfo().update;
  const updates: MenuItemConstructorOptions[] = [
    { id: "checkForUpdates", label: t("update.check"), click: () => openUpdates(true) },
    ...(u.state === "ready" ? [
      { id: "showUpdateDetails", label: t("update.details"), click: () => openUpdates() },
      { id: "installUpdate", label: t("update.install"), click: install },
    ] : []),
  ];

  return [
    ...(mac
      ? [
          {
            label: "Aide",
            submenu: [
              { id: "about", label: t("app.about"), click: showAbout },
              ...updates,
              sep,
              settings,
              sep,
              { role: "services", label: t("app.services") },
              sep,
              { role: "hide", label: t("app.hide") },
              { role: "hideOthers", label: t("app.hideOthers") },
              { role: "unhide", label: t("app.unhide") },
              sep,
              { role: "quit", label: t("app.quit") },
            ],
          } satisfies MenuItemConstructorOptions,
        ]
      : []),
    {
      label: accessKey(t("file.title"), "F"),
      submenu: [
        item("newSession", t("file.newSession"), "newSession", main, { accelerator: "CmdOrCtrl+N" }),
        item("newGrant", t("file.newGrant"), "newGrant", owner, { accelerator: "Shift+CmdOrCtrl+N" }),
        item("addMachine", t("file.addMachine"), "addMachine", owner),
        item("addProject", t("file.addProject"), "addProject", main),
        sep,
        ...(mac ? [] : [settings, sep]),
        { role: "close", label: t("file.close") },
      ],
    },
    {
      label: accessKey(t("edit.title"), "E"),
      submenu: [
        {
          id: "undo",
          label: t("edit.undo"),
          accelerator: "CmdOrCtrl+Z",
          // What the main window's toast offers to undo (an archive), unless typing there; otherwise the text field's own undo.
          click: () => {
            const w = BrowserWindow.getFocusedWindow();
            if (currentMenuState().undo && (!w || w === mainWindow())) command("undo");
            else w?.webContents.undo();
          },
        },
        { role: "redo", label: t("edit.redo") },
        sep,
        { role: "cut", label: t("edit.cut") },
        { role: "copy", label: t("edit.copy") },
        { role: "paste", label: t("edit.paste") },
        { role: "selectAll", label: t("edit.selectAll") },
        sep,
        item("find", t("edit.find"), "find", main, { accelerator: "CmdOrCtrl+F" }),
        // ⌘K, as the sidebar's Search shows; the menu lists ⌘F.
        item("search", t("edit.search"), "search", main, { accelerator: "CmdOrCtrl+K", visible: false }),
      ],
    },
    {
      label: accessKey(t("view.title"), "V"),
      submenu: [
        item("overview", t("view.overview"), "overview", main, { accelerator: "CmdOrCtrl+1", type: "checkbox", checked: st.main && !s }),
        item("nextAttention", t("view.nextAttention"), "nextAttention", main, { accelerator: "CmdOrCtrl+2" }),
        item("nextActive", t("view.nextActive"), "nextActive", main, { accelerator: "CmdOrCtrl+3" }),
        sep,
        item("toggleInspector", s?.inspector === false ? t("view.showInspector") : t("view.hideInspector"), "toggleInspector", !!s && s.canToggleInspector, { accelerator: platformKeys[platform.token].toggleInspector }),
        sep,
        item("toggleSidebar", st.sidebar ? t("view.hideSidebar") : t("view.showSidebar"), "toggleSidebar", main, { accelerator: platformKeys[platform.token].toggleSidebar }),
        { role: "togglefullscreen", label: t("view.fullScreen") },
      ],
    },
    {
      label: accessKey(t("session.title"), "T"),
      submenu: [
        item("answer", t("session.answer"), "answer", !!s?.answerable, { accelerator: "CmdOrCtrl+R" }),
        item("interrupt", t("session.interrupt"), "interrupt", !!s?.interruptible, { accelerator: "CmdOrCtrl+." }),
        item("sideChat", t("session.sideChat"), "sideChat", !!s && !s.archived, { accelerator: "CmdOrCtrl+J" }),
        sep,
        // The arrows type nothing with AltGr, so they are the same on Windows (shared/keys.ts).
        item("prevTurn", t("session.prevTurn"), "prevTurn", !!s, { accelerator: "Alt+CmdOrCtrl+Up" }),
        item("nextTurn", t("session.nextTurn"), "nextTurn", !!s, { accelerator: "Alt+CmdOrCtrl+Down" }),
        sep,
        item("copySessionId", t("session.copyId"), "copySessionId", !!s),
        sep,
        item("archive", t("session.archive"), "archive", !!s?.archivable, { accelerator: "CmdOrCtrl+E" }),
        item("unarchive", t("session.unarchive"), "unarchive", !!s?.archived),
      ],
    },
    {
      label: accessKey(t("window.title"), "W"),
      submenu: [
        { role: "minimize", label: t("window.minimize") },
        ...(mac ? [{ role: "zoom", label: t("window.zoom") } as const] : []),
        sep,
        { id: "mainWindow", label: "Aide", type: "checkbox", checked: !!mainWindow()?.isVisible(), click: () => (showMain(), setImmediate(build)) },
        { id: "settingsWindow", label: t("window.settings"), type: "checkbox", checked: settingsOpen, enabled: main || settingsOpen, click: () => (showSettings(), setImmediate(build)) },
      ],
    },
    {
      role: "help",
      label: accessKey(t("help.title"), "H"),
      submenu: [
        // The releases page: the development repository is private.
        { label: t("help.help"), click: () => shell.openExternal("https://github.com/samir2015dzh/aide/releases") },
        { id: "whatsNew", label: t("help.whatsNew"), click: showWhatsNew },
        { id: "shortcuts", label: t("help.shortcuts"), click: showShortcuts },
        // Windows keeps About in Help; the Microsoft Store updates the app.
        ...(mac ? [] : [sep, { id: "about", label: t("app.about"), click: showAbout }]),
      ],
    },
  ];
}

/** The shortcuts, as the menus list them. */
function showShortcuts() {
  const lines: string[] = [];
  for (const m of template()) {
    if (!Array.isArray(m.submenu)) continue;
    for (const i of m.submenu) if (i.accelerator && i.label && i.registerAccelerator !== false) lines.push(`${keys(String(i.accelerator), platform.token)}\t${i.label}`);
  }
  dialog.showMessageBox({ message: i18n.t("main:menu.help.shortcuts"), detail: lines.join("\n") });
}

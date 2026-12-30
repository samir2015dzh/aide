import type { ComponentType } from "react";
import { draw } from "./draw";

// The other windows (window.html, by their hash): each brings its own page, not the whole app. The menu bar panel gets
// what it shows from the main process.
const pages: Record<string, () => Promise<ComponentType>> = {
  "#tray": async () => (await import("./TrayPanel")).TrayPanel,
  "#settings": async () => (await import("./Settings")).SettingsWindow,
  "#updates": async () => (await import("./update")).UpdatesWindow,
  "#about": async () => (await import("./update")).AboutWindow,
  "#whats-new": async () => (await import("./update")).WhatsNewWindow,
};
draw(await pages[location.hash.split("/")[0]]());

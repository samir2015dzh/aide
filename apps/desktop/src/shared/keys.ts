// Shortcuts are Electron accelerators everywhere (main/menu.ts registers
// them); what the menus and the page show is made from those, in each
// system's own way (docs/windows.md §5.2).

export type KeyPlatform = "mac" | "win";

/**
 * The shortcuts whose keys differ: Windows has no ⌃⌘, and its Ctrl+Alt is
 * AltGr on many keyboards (AltGr+0 types } or @), so they get their own.
 */
export const platformKeys: Record<KeyPlatform, { toggleSidebar: string; toggleInspector: string }> = {
  mac: { toggleSidebar: "Ctrl+Cmd+S", toggleInspector: "Alt+Cmd+0" },
  win: { toggleSidebar: "Ctrl+B", toggleInspector: "Ctrl+Shift+I" },
};

/** "Shift+CmdOrCtrl+N" → "⇧⌘N", in the order macOS shows modifiers, or "Ctrl+Shift+N" on Windows. */
export function keys(accelerator: string, platform: KeyPlatform): string {
  const parts = accelerator.split("+");
  const last = parts.pop() ?? "";
  const key = { Up: "↑", Down: "↓" }[last] ?? last;
  if (platform === "win") {
    const names: [string[], string][] = [[["Ctrl", "CmdOrCtrl"], "Ctrl"], [["Alt"], "Alt"], [["Shift"], "Shift"]];
    return [...names.filter(([ms]) => ms.some((m) => parts.includes(m))).map(([, name]) => name), key].join("+");
  }
  const symbols: [string, string][] = [["Ctrl", "⌃"], ["Alt", "⌥"], ["Shift", "⇧"], ["Cmd", "⌘"], ["CmdOrCtrl", "⌘"]];
  return symbols.filter(([m]) => parts.includes(m)).map(([, sym]) => sym).join("") + key;
}

/**
 * A Windows menu's title with its Alt key (工单 #291 #55): Alt and the letter open it, and the letter picks it in the
 * menu the sidebar's button shows. The letter is marked in the title ("&File"), or after it in brackets where the
 * title has none ("文件(&F)"), as Windows' own Chinese menus do.
 */
export function withAccessKey(label: string, key: string): string {
  const i = label.toLowerCase().indexOf(key.toLowerCase());
  return i >= 0 ? `${label.slice(0, i)}&${label.slice(i)}` : `${label}(&${key.toUpperCase()})`;
}

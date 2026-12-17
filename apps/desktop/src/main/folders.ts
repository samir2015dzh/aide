import path from "node:path";

// The folders a page may open in Files or a terminal (open-folder): a folder named by its whole path, and on Windows
// never a network one (\\server\share, //server/share, \\?\UNC\…), as opening it there may hand this account's sign-in
// to that server (工单 #297 #36).

export function openableFolder(dir: unknown, windows = process.platform === "win32"): dir is string {
  if (typeof dir !== "string") return false;
  if (windows) return path.win32.isAbsolute(dir) && !/^[\\/]{2}/.test(dir);
  return path.isAbsolute(dir);
}

// The programs an app carries (aided, aide; aidedw on Windows) for one system and processor, into a folder:
// built here (scripts/build-programs.sh), or taken from the folder AIDE_PREBUILT names, where they are under a
// release's names (aided-darwin-arm64, aidedw-windows-amd64.exe), as that script leaves them.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import nodeOs from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "../../..");

/** The released file a program is, e.g. aided-windows-amd64.exe. arch as Node names it. */
export function releaseName(name, os, arch) {
  return `${name}-${os}-${arch === "x64" ? "amd64" : "arm64"}${os === "windows" ? ".exe" : ""}`;
}

/** Puts the programs into out, as aided and aide (.exe on Windows). os is "darwin" or "windows". */
export function programs({ os, arch, version, out, prebuilt = process.env.AIDE_PREBUILT }) {
  fs.mkdirSync(out, { recursive: true });
  const exe = os === "windows" ? ".exe" : "";
  const names = os === "windows" ? ["aided", "aidedw", "aide"] : ["aided", "aide"];
  const from = prebuilt || fs.mkdtempSync(path.join(nodeOs.tmpdir(), "aide-programs-"));
  try {
    if (!prebuilt) {
      const script = path.join(root, "scripts/build-programs.sh");
      const env = { ...process.env, VERSION: version };
      execFileSync("bash", [script, os, arch === "x64" ? "amd64" : "arm64", from], { stdio: "inherit", cwd: root, env });
    }
    for (const name of names) {
      fs.copyFileSync(path.join(from, releaseName(name, os, arch)), path.join(out, name + exe));
      fs.chmodSync(path.join(out, name + exe), 0o755);
    }
  } finally {
    if (!prebuilt) fs.rmSync(from, { recursive: true, force: true });
  }
}

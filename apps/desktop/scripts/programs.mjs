// The programs an app carries (aided, aide; aidedw on Windows) for one system and processor, into a folder:
// built here from Go, or taken from the folder AIDE_PREBUILT names, where they are under a release's names
// (aided-darwin-arm64, aidedw-windows-amd64.exe; scripts/build-programs.sh makes the Rust ones, 工单 #320).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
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
  if (prebuilt) {
    for (const name of names) {
      fs.copyFileSync(path.join(prebuilt, releaseName(name, os, arch)), path.join(out, name + exe));
      fs.chmodSync(path.join(out, name + exe), 0o755);
    }
    return;
  }
  // No build names a server: logging in asks for it (docs/accounts.md).
  const ldflags = `-s -w -X github.com/samir2015dzh/aide/internal/machine.Version=${version}`;
  const env = { ...process.env, GOOS: os, GOARCH: arch === "x64" ? "amd64" : "arm64", CGO_ENABLED: "0" };
  for (const name of names) {
    const windowless = name === "aidedw";
    const cmd = windowless ? "./cmd/aided" : `./cmd/${name}`;
    const flags = windowless ? `${ldflags} -H windowsgui` : ldflags;
    execFileSync("go", ["build", "-trimpath", "-ldflags", flags, "-o", path.join(out, name + exe), cmd], { stdio: "inherit", cwd: root, env });
  }
}

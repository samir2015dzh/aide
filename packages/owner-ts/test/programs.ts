// The programs of rust/ the tests run against, built on the first use. All of them in one command: another choice of
// packages would build what they share again, with other features.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

const rust = resolve(import.meta.dirname, "../../../rust");
const debug = resolve(rust, process.env.CARGO_TARGET_DIR ?? "target", "debug");
let built = false;

export function program(name: "aide-relay" | "aided" | "tlspeer"): string {
  if (!built) {
    execFileSync("cargo", ["build", "--locked", "-p", "aide-relay", "-p", "aide-daemon", "--bins", "-p", "aide-peer", "--example", "tlspeer"],
      { cwd: rust, stdio: "inherit" });
    built = true;
  }
  return resolve(debug, name === "tlspeer" ? "examples" : "", name);
}

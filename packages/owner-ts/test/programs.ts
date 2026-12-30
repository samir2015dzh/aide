// The programs of rust/ the tests run against, built as a test file is loaded: a build without a cache takes minutes,
// which no test's time limit is to count. All of them in one command: another choice of packages would build what they
// share again, with other features.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

const rust = resolve(import.meta.dirname, "../../../rust");
const debug = resolve(rust, process.env.CARGO_TARGET_DIR ?? "target", "debug");
execFileSync("cargo", ["build", "--locked", "-p", "aide-relay", "-p", "aide-daemon", "--bins", "-p", "aide-peer", "--example", "tlspeer"],
  { cwd: rust, stdio: "inherit" });

export function program(name: "aide-relay" | "aided" | "tlspeer"): string {
  return resolve(debug, name === "tlspeer" ? "examples" : "", name);
}

// A real aide-relay for the integration tests (the Go one this repo builds): a new server in a temporary folder on a
// free port, with its setup code.
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const repo = resolve(import.meta.dirname, "../../..");
let built = "";

function relayBinary(): string {
  if (!built) {
    const dir = mkdtempSync(join(tmpdir(), "owner-ts-bin-"));
    built = join(dir, "aide-relay");
    execFileSync("go", ["build", "-o", built, "./cmd/aide-relay"], { cwd: repo, stdio: "inherit" });
  }
  return built;
}

async function freePort(): Promise<number> {
  return new Promise((done) => {
    const s = createServer().listen(0, "127.0.0.1", () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => done(port));
    });
  });
}

export type Relay = { url: string; setupCode: string; stop: () => void };

export async function startRelay(): Promise<Relay> {
  const bin = relayBinary();
  const data = mkdtempSync(join(tmpdir(), "owner-ts-relay-"));
  const setupCode = execFileSync(bin, ["setup-code", "--data-dir", data], { encoding: "utf8" }).trim();
  const port = await freePort();
  const p: ChildProcess = spawn(bin, ["serve", "--data-dir", data, "--listen", `127.0.0.1:${port}`], { stdio: "ignore" });
  const url = `http://127.0.0.1:${port}`;
  for (let i = 0; i < 100; i++) {
    try {
      await fetch(url + "/");
      break;
    } catch {
      await new Promise((r) => setTimeout(r, 100));
    }
  }
  return { url, setupCode, stop: () => { p.kill(); rmSync(data, { recursive: true, force: true }); } };
}

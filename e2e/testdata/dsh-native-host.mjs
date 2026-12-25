// A stand-in DSH Host that runs sessions (工单 #303): the real bridge plugin
// (apps/dsh-bridge, its TypeScript source) on the in-memory DSH of its own
// tests (testing/dsh.ts), which keeps its sessions in DSH_HOME: run again, it
// is DSH Desktop started again. Prints {"node"}, {"ready"}, then what DSH Desktop's
// sidebar would show each time the Host's own events change it: {"sidebar":
// [{sessionId, workspace, workspaceTitle, title, running, model, effort,
// permission, tools, archived, open, texts}]}; open: its Agent is up; texts:
// what the owner's and the agent's messages said, of an open one. A line {"type": {sessionId, text}} on stdin is the
// owner's message in a window; {"stop": sessionId}, its stop button;
// {"create": folder}, a new session of the owner's there; {"open": sessionId},
// a click on one. {"sidebar": true} prints the sidebar. Ends when stdin closes.
import { registerHooks } from "node:module";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const out = (o) => process.stdout.write(JSON.stringify(o) + "\n");
out({ node: process.version });
// DSH resolves its own MCP client for a plugin; here it only keeps the settings.
const mcp = "data:text/javascript,export const Config = (c) => c;";
registerHooks({ resolve: (name, context, next) => (name === "@deepseek-ai/dsh-mcp-client" ? { url: mcp, shortCircuit: true } : next(name, context)) });
const [entry] = process.argv.slice(2);
const load = (file) => import(pathToFileURL(file).href);
const { FakeDsh } = await load(join(dirname(entry), "..", "testing", "dsh.ts"));
const plugin = await load(entry);

const dsh = new FakeDsh(process.env.DSH_HOME);
const sidebar = () =>
  out({
    sidebar: dsh.workspaces.flatMap((w) =>
      w.sessionIds.map((id) => {
        const a = dsh.agents.get(id);
        const shown = { sessionId: id, archived: dsh.archived.includes(id), open: a !== undefined };
        if (!a) return shown;
        return {
          ...shown,
          workspace: w.path,
          workspaceTitle: w.title,
          title: a.session.title,
          running: a.status === "running",
          model: `${a.selection.provider}/${a.selection.model}`,
          effort: a.selection.reasoningEffort ?? "",
          permission: a.permission,
          texts: a.session.log.flatMap((e) => (e.data.message?.content ?? (e.type === "user/message" ? e.data.content : [])).flatMap((c) => (c.type === "text" ? [c.text] : []))),
          tools: a.plugins.filter((p) => !p.disposed).map((p) => p.config.serverName),
        };
      }),
    ),
  });
dsh.on("agent/status", sidebar);
const disposers = [];
plugin.apply({ ...dsh.ctx, effect: (fn) => disposers.push(fn()) });
out({ ready: true });

for await (const line of createInterface({ input: process.stdin })) {
  const ask = JSON.parse(line);
  if (ask.type) dsh.type(ask.type.sessionId, ask.type.text);
  else if (ask.stop) dsh.services.sessionController.cancel({ sessionId: ask.stop });
  else {
    if (ask.create) {
      const { workspaceRegistry: r, sessionController: c } = dsh.services;
      const ws = (await r.resolveByPath(ask.create)) ?? (await r.create(ask.create));
      out({ created: (await c.create({ workspaceId: ws.id })).sessionId });
    }
    if (ask.open) dsh.live(ask.open);
    sidebar();
  }
}
for (const d of disposers) await d();
process.exit(0);

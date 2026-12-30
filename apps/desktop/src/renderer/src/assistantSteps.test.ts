import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import { assistantRules, assistantSteps, byMCP, mcpState } from "./assistantSteps.ts";

const locale = (lang: string) => JSON.parse(fs.readFileSync(new URL(`../../locales/${lang}/connect.json`, import.meta.url), "utf8")).assistants;

test("the MCP address: there, not connected yet, a server older than it, or one with MCP off", () => {
  assert.equal(mcpState({ relayConnected: true, mcpUrl: "https://relay.example.com/mcp/k" }), "ready");
  assert.equal(mcpState({ relayConnected: false, mcpUrl: "" }), "offline");
  assert.equal(mcpState(null), "offline");
  assert.equal(mcpState({ relayConnected: true, mcpUrl: "", relayOlderThanMcp: true }), "older");
  assert.equal(mcpState({ relayConnected: true, mcpUrl: "" }), "off");
});

test("an MCP assistant without an address shows no step that pastes one, and says why", () => {
  assert.deepEqual(assistantSteps("chatgpt", "older"), { steps: [], copy: false, note: "mcpOlder" });
  assert.deepEqual(assistantSteps("chatgpt", "off"), { steps: [], copy: false, note: "mcpOff" });
  assert.deepEqual(assistantSteps("claude", "offline"), { steps: [], copy: false, note: "mcpOffline" });
  assert.equal(assistantSteps("claude", "ready").copy, true);
  // The CLI's assistants send a message, which is always there.
  assert.deepEqual(assistantSteps("grok", "off"), { steps: ["cli1", "cli2", "cli3"], copy: true, note: null });
});

test("each MCP assistant has steps of its own, which name its own app's menus and no other's", () => {
  for (const lang of ["zh-CN", "en"]) {
    const a = locale(lang);
    for (const kind of byMCP) {
      const [first] = assistantSteps(kind, "ready").steps;
      const text: string = a.steps[kind];
      assert.ok(text, `${lang}: assistants.steps.${kind}`);
      assert.ok(first === `steps.${kind}`);
      const others = [...byMCP].filter((k) => k !== kind);
      for (const o of others) assert.ok(!text.includes(o === "claude" ? "Claude" : "ChatGPT"), `${lang}: ${kind}'s steps name ${o}`);
    }
    for (const k of ["mcpOlder", "mcpOff"]) assert.ok(a[k] && !a[k].includes("HTTPS"), `${lang}: ${k} isn't put down to HTTPS`);
    assert.ok(/更新|[Uu]pdate/.test(a.mcpOlder), `${lang}: an older server is told to update`);
  }
});

test("each step is one short line, and the rules it left out are all behind 技术要求, in both ways to connect", () => {
  for (const lang of ["zh-CN", "en"]) {
    const a = locale(lang);
    for (const kind of ["grok", "claude"]) {
      const said = (k: string): string => k.split(".").reduce((o, x) => o[x], a);
      for (const k of assistantSteps(kind, "ready").steps) assert.ok(said(k).length <= (lang === "en" ? 140 : 70), `${lang}: ${k} is ${said(k).length} long`);
      const rules = assistantRules(kind).map(said).join("\n");
      // 工单 #122, #282: keepalive and push watching both, and only a real reply and ack count.
      for (const w of lang === "en" ? ["keepalive", "push watching", "replies", "ack", "took it"] : ["保活", "推送盯守", "真实消息", "ack", "已取信"]) assert.ok(rules.includes(w), `${lang}: ${kind}'s rules say ${w}`);
    }
  }
});

import assert from "node:assert/strict";
import { test } from "node:test";
import type { AgentStatus, CustomAgent } from "@aide/proto/machine";
import { agentOf, detect, fixes, formOf, formProblem, installs, joinArgs, looksSecret, needs, seenOut, splitArgs, stateKey, terminalCommand } from "./connectGuideLogic.ts";

const status = (o: Partial<AgentStatus>) => ({ name: "x", available: false, loggedIn: false, checking: false, problem: 0, detail: "", ...o }) as AgentStatus;

test("the status says what the machine's check found", () => {
  assert.equal(detect(undefined, false, true), "offline");
  assert.equal(detect(undefined, true, false), "checking");
  assert.equal(detect(undefined, true, true), "missing");
  assert.equal(detect(status({ available: true, loggedIn: true }), true, true), "ready");
  assert.equal(detect(status({ available: true }), true, true), "signIn");
  assert.equal(detect(status({ available: true, loginUnconfirmed: true }), true, true), "unconfirmed"); // 工单 #112
  assert.equal(detect(status({ checking: true }), true, true), "checking");
  // Being checked again, it stays what it was found to be.
  assert.equal(detect(status({ available: true, loggedIn: true, checking: true }), true, true), "ready");
  assert.equal(detect(status({ problem: 1 }), true, true), "missing");
  assert.equal(detect(status({ problem: 2, detail: "Claude" }), true, true), "appOnly");
  assert.equal(detect(status({ problem: 4 }), true, true), "broken");
  assert.equal(detect(status({ problem: 6, detail: "boom" }), true, true), "broken");
});

// 工单 #175/#176: a check with no answer is said apart from a program that fails to start; a found agent whose version
// its check could not read says its version is unknown.
test("the status line says which went wrong, and an unknown version", () => {
  assert.equal(stateKey("broken", status({ problem: 4 })), "state.noAnswer");
  assert.equal(stateKey("broken", status({ problem: 6, detail: "boom" })), "state.broken");
  assert.equal(stateKey("ready", status({ available: true, loggedIn: true, version: "1.2.3" })), "state.readyVersion");
  assert.equal(stateKey("ready", status({ available: true, loggedIn: true })), "state.readyNoVersion");
  assert.equal(stateKey("signIn", status({ available: true }), "claude"), "state.signInClaude");
  assert.equal(stateKey("signIn", status({ available: true }), "codex"), "state.signIn");
});

test("what to try follows the line and what is wrong", () => {
  assert.deepEqual(fixes("claude", "appOnly"), ["claude.fixCodeTab", "fix.checkAgain"]);
  assert.deepEqual(fixes("claude", "missing"), ["claude.fixInstall", "claude.fixWhere", "fix.checkAgain"]);
  assert.deepEqual(fixes("deepseek", "missing"), ["deepseek.fixInstall", "deepseek.fixWhere", "fix.checkAgain"]);
  assert.deepEqual(fixes("codex", "signIn"), ["codex.fixSignIn", "fix.checkAgain"]);
  assert.deepEqual(fixes("deepseek", "broken"), ["fix.broken", "fix.checkAgain"]);
  // The DSH app found where Windows says, its dsh not in it: what to do about that, not how to install DSH.
  assert.deepEqual(fixes("deepseek", "appOnly"), ["deepseek.fixAppOnly", "fix.checkAgain"]);
  assert.deepEqual(fixes("custom", "missing"), ["fix.customMissing", "fix.checkAgain"]);
  assert.deepEqual(fixes("codex", "ready"), []);
});

test("a program is run in a terminal by its path, quoted", () => {
  assert.equal(terminalCommand("C:\\Users\\me\\AppData\\Roaming\\Claude\\claude-code\\2.1.300\\claude.exe", "", true), '& "C:\\Users\\me\\AppData\\Roaming\\Claude\\claude-code\\2.1.300\\claude.exe"');
  assert.equal(terminalCommand("/usr/local/bin/codex", "login", false), '"/usr/local/bin/codex" login');
});

test("arguments split at spaces, quotes keep one together, backslashes stay", () => {
  assert.deepEqual(splitArgs("-y @zed-industries/claude-code-acp"), ["-y", "@zed-industries/claude-code-acp"]);
  assert.deepEqual(splitArgs('  --profile acp  --dir "C:\\My Agents\\x"  '), ["--profile", "acp", "--dir", "C:\\My Agents\\x"]);
  assert.deepEqual(splitArgs(`--name 'a "b"' ""`), ["--name", 'a "b"', ""]);
  assert.deepEqual(splitArgs(""), []);
  for (const args of [["-y", "@zed-industries/claude-code-acp"], ["--dir", "C:\\My Agents\\x", ""], ['a "b"']]) {
    assert.deepEqual(splitArgs(joinArgs(args)), args);
  }
});

test("secret-looking variables are secret, as on the machine", () => {
  for (const n of ["ANTHROPIC_API_KEY", "GITHUB_TOKEN", "DB_PASSWORD", "client_secret"]) assert.ok(looksSecret(n), n);
  for (const n of ["FAKE_ACP_STATE", "HTTPS_PROXY", "NODE_OPTIONS"]) assert.ok(!looksSecret(n), n);
});

test("the form says what is missing, and gives the machine the agent", () => {
  const builtIn = ["claude", "codex", "deepseek"];
  const f = { name: "claude-acp", command: "npx", args: "-y @zed-industries/claude-code-acp", env: [{ name: "ANTHROPIC_API_KEY", value: "sk-ant-1", secret: false }], dir: "" };
  assert.equal(formProblem(f, builtIn), null);
  assert.equal(formProblem({ ...f, name: "Claude ACP" }, builtIn), "name");
  assert.equal(formProblem({ ...f, name: "deepseek" }, builtIn), "builtIn");
  assert.equal(formProblem({ ...f, command: " " }, builtIn), "command");
  assert.equal(formProblem({ ...f, env: [{ name: "1X", value: "v", secret: false }] }, builtIn), "envName");
  assert.equal(formProblem({ ...f, env: [{ name: "A", value: "1", secret: false }, { name: "a", value: "2", secret: false }] }, builtIn), "envTwice");
  assert.equal(formProblem({ ...f, env: [{ name: "ANTHROPIC_API_KEY", value: "", secret: false }] }, builtIn), "envValue");
  // An empty row is no variable.
  assert.equal(formProblem({ ...f, env: [...f.env, { name: "", value: "", secret: false }] }, builtIn), null);
  assert.deepEqual(agentOf({ ...f, env: [...f.env, { name: " MODE ", value: "fast", secret: false }, { name: "", value: "", secret: false }] }), {
    name: "claude-acp",
    command: "npx",
    args: ["-y", "@zed-industries/claude-code-acp"],
    env: [{ name: "ANTHROPIC_API_KEY", value: "sk-ant-1", secret: true }, { name: "MODE", value: "fast", secret: false }],
    dir: "",
  });
});

test("an agent the machine has comes back with its secrets saved, not shown", () => {
  const saved = { name: "claude-acp", command: "npx", args: ["-y", "@zed-industries/claude-code-acp"], env: [{ name: "ANTHROPIC_API_KEY", value: "", secret: true }], dir: "" } as unknown as CustomAgent;
  const f = formOf(saved);
  assert.equal(f.args, "-y @zed-industries/claude-code-acp");
  assert.deepEqual(f.env, [{ name: "ANTHROPIC_API_KEY", value: "", secret: true, saved: true }]);
  assert.equal(formProblem(f, []), null); // left empty, the machine keeps it
  assert.deepEqual(agentOf(f).env, [{ name: "ANTHROPIC_API_KEY", value: "", secret: true }]);
});

import zhCommon from "../../locales/zh-CN/common.json" with { type: "json" };
import enCommon from "../../locales/en/common.json" with { type: "json" };
import zhConnect from "../../locales/zh-CN/connect.json" with { type: "json" };
import enConnect from "../../locales/en/connect.json" with { type: "json" };

test("#122 onboarding prompts include keepalive, 3-platform inbox watching, and real-message acceptance", () => {
  for (const phrase of ["保活", "信箱盯守", "常驻进程型", "webhook", "会话型", "message_list", "message_wake", "message_ack", "held=true", "真实消息", "显示在线"]) {
    assert.ok(zhCommon.personal.connectMessage.includes(phrase), `zh connectMessage missing ${phrase}`);
  }
  for (const phrase of ["Keepalive", "Inbox watching", "daemon/gateway", "Webhook-woken", "Session-based", "message_list", "message_wake", "message_ack", "held=true", "real message"]) {
    assert.ok(enCommon.personal.connectMessage.includes(phrase), `en connectMessage missing ${phrase}`);
  }
  // 工单 #227: the webhook doorbell first, polling after, an external hook only as a last resort.
  const inOrder = (text: string, words: string[]) => words.map((w) => text.indexOf(w)).every((i, n, a) => i >= 0 && (n === 0 || i > a[n - 1]));
  assert.ok(inOrder(zhCommon.personal.connectMessage, ["首选 webhook 门铃", "次选", "末选"]));
  assert.ok(inOrder(enCommon.personal.connectMessage, ["First choice, the webhook doorbell", "Otherwise", "Last resort"]));
  assert.ok(inOrder(zhConnect.assistants.connectedBody, ["首选", "次选", "兜底"]) && inOrder(zhConnect.assistants.mcp3Full, ["首选", "次选", "兜底"]));
  assert.ok(zhConnect.assistants.connectedBody.includes("保活") && zhConnect.assistants.connectedBody.includes("信箱盯守"));
  assert.ok(enConnect.assistants.connectedBody.includes("keepalive") && enConnect.assistants.connectedBody.includes("inbox watching"));
});

// 工单 #245: rotate before the 1-hour token expires, keep the job a doorbell runs enabled when polling stops,
// and accept only a real reply + ack (online, taken or a 202 don't count), in both languages.
test("#245 onboarding prompts carry token rotation, the doorbell's job kept enabled, and reply + ack acceptance", () => {
  for (const phrase of ["expires_in=3600", "expires_at", "剩余不足 5 分钟", "连接成功时重置", "停轮询不得连带停掉消息处理", "两个开关", "保持它启用", "message_ack，闭环", "taken", "202", "改过任何保活、唤醒或调度设置"]) {
    assert.ok(zhCommon.personal.connectMessage.includes(phrase), `zh connectMessage missing ${phrase}`);
  }
  for (const phrase of ["expires_in=3600", "expires_at", "less than 5 minutes", "reset your reconnect backoff when a connection succeeds", "Turning polling off must not turn handling off", "two switches", "keep the job enabled", "reply and message_ack", "taken", "202", "After changing any keepalive, wake or schedule setting"]) {
    assert.ok(enCommon.personal.connectMessage.includes(phrase), `en connectMessage missing ${phrase}`);
  }
  // The owner's own steps, in the words the app shows: a reply in the conversation; online or 已取信 / "took it" don't count.
  for (const text of [zhConnect.assistants.mcp3Full, zhConnect.assistants.connectedBody]) {
    for (const phrase of ["1 小时", "job", "ack", "看到它的回复", "「已取信」"]) assert.ok(text.includes(phrase), `zh owner copy missing ${phrase}: ${text}`);
  }
  for (const text of [enConnect.assistants.mcp3Full, enConnect.assistants.connectedBody]) {
    for (const phrase of ["1-hour access token", "job", "acks", "answer", '"took it"']) assert.ok(text.includes(phrase), `en owner copy missing ${phrase}: ${text}`);
  }
  assert.ok(zhConnect.assistants.cli3Full.includes("ack") && zhConnect.assistants.cli3Full.includes("「已取信」"));
  assert.ok(enConnect.assistants.cli3Full.includes("acks") && enConnect.assistants.cli3Full.includes('"took it"'));
});

// 工单 #282: six-step reusable onboarding standard (install.sh, auth login + env-only password + managed-env browser OAuth,
// 5m/10m keepalive, MCP push watching + 5-15m fallback + keepalive-without-push warning, single-refresher rotating token discipline,
// and seconds-level wake acceptance).
test("#282 onboarding prompts carry the six-step keepalive + push-watching standard in both languages", () => {
  for (const phrase of [
    "install.sh",
    "auth login",
    "AIDE_PASSWORD",
    "命令历史",
    "OAuth 2.1 + PKCE",
    "至少每 5 分钟",
    "10 分钟在线窗口",
    "只保活、不听推送，不算接通",
    "subscriptions/listen",
    "messages.push.uri",
    "5–15 分钟",
    "轮换制",
    "同一份令牌存档只许一个刷新者",
    "互斥锁",
    "回读最新存档",
    "整族",
    "秒级唤醒",
  ]) {
    assert.ok(zhCommon.personal.connectMessage.includes(phrase), `zh connectMessage missing ${phrase}`);
  }
  for (const phrase of [
    "install.sh",
    "auth login",
    "AIDE_PASSWORD",
    "shell history",
    "OAuth 2.1 + PKCE",
    "at least every 5 minutes",
    "10 minutes",
    "keepalive alone without listening for pushes does not count as connected",
    "subscriptions/listen",
    "messages.push.uri",
    "5-15 minutes",
    "refresh tokens rotate",
    "Single refresher per token store",
    "exclusive lock",
    "re-read",
    "token family",
    "woken within seconds",
  ]) {
    assert.ok(enCommon.personal.connectMessage.includes(phrase), `en connectMessage missing ${phrase}`);
  }
  for (const text of [zhConnect.assistants.mcp3Full, zhConnect.assistants.connectedBody]) {
    for (const phrase of ["messages.push.uri", "5–15 分钟", "只许一个刷新者", "秒级被唤醒"]) {
      assert.ok(text.includes(phrase), `zh owner copy missing ${phrase}: ${text}`);
    }
  }
  for (const text of [enConnect.assistants.mcp3Full, enConnect.assistants.connectedBody]) {
    for (const phrase of ["messages.push.uri", "5–15 minute", "single refresher", "woken within seconds"]) {
      assert.ok(text.includes(phrase), `en owner copy missing ${phrase}: ${text}`);
    }
  }
  assert.ok(zhConnect.assistants.cli1Full.includes("OAuth"));
  assert.ok(enConnect.assistants.cli1Full.includes("OAuth"));
});

test("needs: what must be there first, the same whatever the machine says now; Antigravity's sign-in apart as its owner's (工单 #133, #193)", () => {
  assert.deepEqual(needs("antigravity"), ["antigravity.needServer", "antigravity.needSignIn"]);
  assert.deepEqual(needs("codex"), ["codex.need1", "codex.need2"]);
  assert.deepEqual(needs("deepseek"), ["deepseek.need1", "deepseek.need2", "deepseek.need3"]);
  assert.deepEqual(installs, { antigravity: "antigravity-acp" });
});

// 工单 #180: signed out by what its last run said — not by its own check — it says so, a test run checks again first,
// and only then the sign-in; Antigravity's "before you start" says its app's sign-in may not carry over.
test("signed out by its last run: said so, and a test run comes first", () => {
  const seen = status({ available: true, signInSeen: { signedIn: false, why: "not logged in" } as AgentStatus["signInSeen"] });
  assert.equal(seenOut(seen), true);
  assert.equal(seenOut(status({ available: true })), false);
  assert.equal(seenOut(status({ available: true, loginUnconfirmed: true })), false);
  assert.equal(stateKey("signIn", seen, "antigravity"), "state.signInSeen");
  assert.deepEqual(fixes("antigravity", "signIn", true), ["fix.retest", "antigravity.fixSignIn", "fix.checkAgain"]);
  assert.deepEqual(fixes("antigravity", "signIn"), ["antigravity.fixSignIn", "fix.checkAgain"]);
});

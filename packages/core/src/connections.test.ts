import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { MachineSchema, type Machine } from "@aide/proto/local";
import { AgentLoginState, AgentProblem, DSHBridgeInstallState, DSHBridgeOffline, DSHBridgeState } from "@aide/proto/machine";
import { describe, expect, test } from "vitest";
import { agentEntry, bridgeReminders, bridgeView, bridgesSilent, clientCategory, grantCategory, grantsByCategory, machineConnections, rowPresence } from "./connections";
import { codingAgentShort, codingAgentTitle } from "./agents";
import { FailureKind, FailureSchema } from "@aide/proto/session";
import { codingBotState, personalBotState } from "./roster";
import { failureAdvice, shortTime } from "./text";
import { bridgeOutdatedNotices } from "./notices";

const now = new Date("2026-11-22T10:00:00Z");
const checked = timestampFromDate(new Date("2026-11-22T09:58:00Z"));

function machine(agents: object[], over: Partial<Machine> = {}): Machine {
  return create(MachineSchema, {
    machineId: "m1",
    machineName: "work-pc",
    online: true,
    status: { agents: agents.map((a) => ({ checkedAt: checked, ...a })) },
    ...over,
  } as never);
}

describe("connections", () => {
  // 工单 #183: Antigravity signs in from Aide: not signed in (or unconfirmed), its row offers it; under way, it says so.
  test("Antigravity's row offers its sign-in from Aide", () => {
    const row = (o: object) => machineConnections(machine([{ name: "antigravity", available: true, capabilities: { loginInAide: true }, ...o }]), now).rows[0];
    expect(row({ loggedIn: false }).fix).toBe("agentLogin");
    expect(row({ loginUnconfirmed: true }).fix).toBe("agentLogin");
    const waiting = row({ login: { state: AgentLoginState.WAITING } });
    expect([waiting.state, waiting.text, waiting.fix]).toEqual(["checking", "正在登录…", "agentLogin"]);
    expect(row({ loggedIn: true }).fix).toBeUndefined();
    // One that ended without it signed in says how, first.
    expect(row({ loginUnconfirmed: true, login: { state: AgentLoginState.FAILED, detail: "not offered" } }).lacks).toBe("上次登录没完成：not offered。可以再试一次。");
    // Without the capability (an older machine), as before.
    expect(machineConnections(machine([{ name: "antigravity", available: true, loggedIn: false }]), now).rows[0].fix).toBe("signIn");
  });

  // 工单 #180: signed out by what its last run said, the row says so in its words, and that a test run checks again.
  test("an agent signed out by its last run says why", () => {
    const seen = machineConnections(machine([{ name: "antigravity", available: true, loggedIn: false, signInSeen: { signedIn: false, why: "authentication required" } }]), now).rows[0];
    expect([seen.text, seen.lacks]).toEqual(["未登录", "Antigravity 上次在 Aide 里运行时说它没登录（authentication required）：可以在连接页点「运行测试」再验一次。"]);
    const plain = machineConnections(machine([{ name: "antigravity", available: true, loggedIn: false }]), now).rows[0];
    expect(plain.lacks).toBe("Antigravity 装了但没登录：这台机器上暂时不能把任务派给它。");
  });

  // 工单 #201: "can't run" says what it rests on (what its check found, when, how many in a row); a check with no answer
  // is "no answer", never "can't run"; one held (it worked before) leaves the agent as it was, and says so.
  test("an agent's failed check says why and when", () => {
    const at = new Date("2026-11-22T09:57:00Z");
    const when = shortTime(at, now);
    const row = (o: object) => machineConnections(machine([{ name: "antigravity", version: "1.2.3", ...o }]), now).rows[0];
    const silent = row({ available: false, problem: AgentProblem.TIMED_OUT, detail: "no answer to ACP's handshake within 45s",
      lastFailure: { reason: "no answer to ACP's handshake within 45s", at: timestampFromDate(at), inARow: 3, problem: AgentProblem.TIMED_OUT } });
    expect([silent.state, silent.text, silent.lacks]).toEqual(["missing", "检查无回应", `最近一次检查（${when}）的结果：no answer to ACP's handshake within 45s（连续 3 次）。`]);
    const failed = row({ available: false, problem: AgentProblem.FAILED, detail: "initialize: it ended before answering (exit status 1)",
      lastFailure: { reason: "initialize: it ended before answering (exit status 1)", at: timestampFromDate(at), inARow: 1, problem: AgentProblem.FAILED } });
    expect([failed.text, failed.lacks]).toEqual(["运行不了", `最近一次检查（${when}）的结果：initialize: it ended before answering (exit status 1)（连续 1 次）。`]);
    const held = row({ available: true, loggedIn: true, lastFailure: { reason: "no answer to ACP's handshake within 45s", at: timestampFromDate(at), inARow: 1, held: true, problem: AgentProblem.TIMED_OUT } });
    expect([held.state, held.text]).toEqual(["ok", "可以用 · 1.2.3"]);
    expect(held.lacks).toBe(`最近一次检查（${when}）没得到回应（no answer to ACP's handshake within 45s，连续 1 次）。单次没回应不算运行不了：连续几次都没回应之前，仍按上次有回应的检查显示。`);
    // A machine before 工单 #201 sends no failure: what it said, as before.
    expect(row({ available: false, problem: AgentProblem.FAILED, detail: "boom" }).lacks).toBe("boom");
    expect(codingBotState(machine([{ name: "antigravity", available: false, problem: AgentProblem.TIMED_OUT }]), "antigravity", now)?.word).toBe("检查无回应");
  });

  test("Claude Desktop signed in and the command line not are two rows that say so (工单 #44)", () => {
    const c = machineConnections(machine([{ name: "claude", available: true, version: "2.1.330", loggedIn: false, desktop: { installed: true, signedIn: true } }]), now);
    expect(c.rows.map((r) => [r.id, r.state, r.text])).toEqual([
      ["claude-desktop", "ok", "已登录"],
      ["claude-cli", "missing", "未登录"],
    ]);
    expect(c.rows[1].lacks).toContain("Desktop 的登录不会续给它");
    expect(c.state).toBe("missing");
  });

  test("DSH with its plugin in each of its states (工单 #46)", () => {
    const dsh = (bridge: object) => machineConnections(machine([{ name: "deepseek", available: true, version: "1.4.0", dshBridge: { latestVersion: "0.3.0", ...bridge } }]), now).rows;
    const st = (b: object) => dsh(b).map((r) => [r.id, r.state, r.text]);
    // Prepared or not is Aide's business, not the owner's (工单 #59): not installed either way.
    expect(st({ state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED })[1]).toEqual(["deepseek-bridge", "partial", "未安装"]);
    expect(st({ state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED, packagePath: "/x.tgz" })[1]).toEqual(["deepseek-bridge", "partial", "未安装"]);
    expect(st({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0" })).toEqual([
      ["deepseek", "ok", "已检测到 · 1.4.0"],
      ["deepseek-bridge", "ok", "已安装 · 0.3.0"],
    ]);
    expect(st({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.2.9" })[1][2]).toBe("版本过旧（0.2.9，最新 0.3.0）");
    // 0.4.0 (工单 #279, for DSH 0.3.0) is newer than 0.3.0, not older; the minor counts as a number.
    const v040 = (version: string) => machineConnections(machine([{ name: "deepseek", available: true, dshBridge: { latestVersion: "0.4.0", state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version } }]), now).rows[1];
    expect([v040("0.4.0").state, v040("0.4.0").text]).toEqual(["ok", "已安装 · 0.4.0"]);
    expect(v040("0.3.0").text).toBe("版本过旧（0.3.0，最新 0.4.0）");
    expect(v040("0.10.0").text).toBe("已安装 · 0.10.0");
    // Without its plugin, DSH works only in part, and the gap is said.
    const r = dsh({ state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED });
    expect(r[0].state).toBe("partial");
    expect(r[1].lacks).toContain("可以用：Aide 发起的 DSH 任务");
    expect(r[1].fix).toBe("prepareBridge");
  });

  test("the install handed to DSH (工单 #59): at it, failed with DSH's reason, waiting for a restart; answering wins", () => {
    const row = (bridge: object) => machineConnections(machine([{ name: "deepseek", available: true, dshBridge: { latestVersion: "0.3.1", ...bridge } }]), now).rows[1];
    const notInstalled = { state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED };
    const at = row({ ...notInstalled, install: { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING, sessionId: "s1" } });
    expect([at.state, at.text, at.fix]).toEqual(["checking", "DSH 正在安装…", "installBridge"]);
    const failed = row({ ...notInstalled, install: { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED, reason: "别的插件的常驻连接器占着 uv.exe" } });
    expect([failed.state, failed.text, failed.lacks]).toEqual(["partial", "DSH 没装成功", "别的插件的常驻连接器占着 uv.exe"]);
    const restart = row({ ...notInstalled, install: { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RESTART } });
    expect([restart.text, restart.fix]).toEqual(["已装好，等 DSH Desktop 重启", "openDSH"]);
    const done = row({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.1", install: { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED } });
    expect([done.state, done.text]).toEqual(["ok", "已安装 · 0.3.1"]);
  });

  test("installed and not answering (工单 #307): as its machine says why; only a restart it waits for is called that", () => {
    const { DSH_CLOSED, RESTART, STARTING, SILENT, UNKNOWN } = {
      DSH_CLOSED: DSHBridgeOffline.DSH_BRIDGE_OFFLINE_DSH_CLOSED, RESTART: DSHBridgeOffline.DSH_BRIDGE_OFFLINE_RESTART, STARTING: DSHBridgeOffline.DSH_BRIDGE_OFFLINE_STARTING,
      SILENT: DSHBridgeOffline.DSH_BRIDGE_OFFLINE_SILENT, UNKNOWN: DSHBridgeOffline.DSH_BRIDGE_OFFLINE_UNKNOWN,
    };
    const dsh = (bridge: object) => machine([{ name: "deepseek", available: true, loggedIn: true, version: "1.4.0", dshBridge: { latestVersion: "0.7.0", state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_RUNNING, ...bridge } }]);
    const row = (bridge: object) => machineConnections(dsh(bridge), now).rows[1];
    const bot = (bridge: object) => codingBotState(dsh(bridge), "deepseek", now)!;
    // A silent one's install is sent as failed, for older apps: its own state is said here.
    const failed = { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_FAILED, sessionId: "s1", reason: "给旧版看的话" };
    const old = { offline: SILENT, installedVersion: "0.3.0", install: failed };
    expect([row(old).state, row(old).text, row(old).fix]).toEqual(["partial", "已安装，但没上线", "reinstallBridge"]);
    expect(row(old).lacks).toContain("装的是 0.3.0，配套的是 0.7.0，可能太旧");
    expect(row(old).lacks).toContain("重启解决不了，点「重新安装／更新插件」");
    expect([bot(old).word, bot(old).line, bot(old).presence, bot(old).fix, bot(old).alert]).toEqual(["插件没上线", row(old).lacks, "unconfirmed", "reinstallBridge", "bridgeDown"]);
    // The very version Aide brings is not called old; a version that can't be read may be.
    expect(row({ offline: SILENT, installedVersion: "0.7.0" }).lacks).toContain("版本是配套的 0.7.0");
    expect(row({ offline: SILENT, installedVersion: "0.7.0" }).lacks).not.toContain("旧");
    expect(row({ offline: SILENT }).lacks).toContain("可能版本过旧");
    // Being installed again, or that failed: still DSH's word, with the install's own.
    expect([bot({ installedVersion: "0.3.0", install: { state: DSHBridgeInstallState.DSH_BRIDGE_INSTALL_STATE_RUNNING } })].map((b) => [b.word, b.alert, b.fix])).toEqual([["正在装插件", "bridgeDown", "installBridge"]]);
    expect([bot({ installedVersion: "0.3.0", install: failed })].map((b) => [b.word, b.line, b.fix])).toEqual([["插件没装成功", "给旧版看的话", "installBridge"]]);
    const restart = { offline: RESTART, installedVersion: "0.7.0" };
    expect([row(restart).text, row(restart).fix, bot(restart).word, bot(restart).alert]).toEqual(["已装好，等 DSH Desktop 重启", "openDSH", "插件待重启", undefined]);
    expect([row({ offline: DSH_CLOSED }).text, row({ offline: DSH_CLOSED }).fix, bot({ offline: DSH_CLOSED }).word]).toEqual(["已安装，DSH Desktop 没开", "openDSH", "已登录"]);
    expect(row({ offline: DSH_CLOSED }).lacks).toContain("插件没问题");
    expect([row({ offline: STARTING }).state, row({ offline: STARTING }).text]).toEqual(["checking", "已安装，等它上线"]);
    expect([row({ offline: UNKNOWN }).text, row({ offline: UNKNOWN }).fix]).toEqual(["已安装，没有应答", "reinstallBridge"]);
    for (const offline of [DSH_CLOSED, STARTING, UNKNOWN]) expect(row({ offline }).lacks).not.toContain("重启");
    // A machine before 工单 #307 says no offline: as it was.
    expect([row({ version: "0.3.0" }).text, bot({ install: failed }).word]).toEqual(["已安装，DSH Desktop 没开", "已登录"]);
  });

  test("one entry per agent, one name, one state (工单 #53): DSH is DSH, DeepSeek only its models", () => {
    expect(codingAgentTitle("deepseek")).toBe("DSH");
    expect(codingAgentShort("deepseek")).toBe("DSH");
    const c = machineConnections(
      machine([
        { name: "claude", available: true, version: "2.1.330", loggedIn: true, desktop: { installed: true, signedIn: true } },
        { name: "deepseek", available: true, loggedIn: true, version: "1.4.0", models: [{ id: "v4", name: "DeepSeek V4" }], dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED } },
        { name: "codex", available: true, loggedIn: true },
      ]),
      now,
    );
    const claude = agentEntry(c, "claude")!;
    expect(claude.rows.map((r) => r.id)).toEqual(["claude-desktop", "claude-cli"]);
    // Its state is its main row's, the command line Aide runs, on the desktop as on the phone (工单 #56).
    expect([claude.state, claude.text]).toEqual(["ok", "已登录 · 2.1.330"]);
    // What each signed-in row says beyond "已登录", for under an entry that says it already (工单 #196).
    expect(claude.rows.map((r) => r.beyond)).toEqual(["", "2.1.330"]);
    const dsh = agentEntry(c, "deepseek")!;
    expect(dsh.rows.map((r) => r.title)).toEqual(["DSH", "DSH 的 Aide 插件"]);
    expect(dsh.rows[0].note).toBe("它可以用的模型：\nDeepSeek V4");
    // 工单 #136 P18: a line a provider, its models by their IDs (DSH's ["provider","model"], named "Provider · model"),
    // a long list cut with how many more — not raw IDs in a row.
    const many = machineConnections(
      machine([{ name: "deepseek", available: true, loggedIn: true, models: [
        { id: '["deepseek-official","deepseek-v4-flash"]', name: "DeepSeek · deepseek-v4-flash" },
        { id: '["deepseek-official","deepseek-v4-pro"]', name: "DeepSeek · deepseek-v4-pro" },
        ...["a", "b", "c", "d", "e"].map((x) => ({ id: `["magpie","m-${x}"]` })),
      ] }]),
      now,
    );
    expect(agentEntry(many, "deepseek")!.rows[0].note).toBe("它可以用的模型：\nDeepSeek：deepseek-v4-flash、deepseek-v4-pro\nmagpie：m-a、m-b、m-c、m-d 等 1 个");
    expect([dsh.state, dsh.text]).toEqual(["partial", "已登录 · 1.4.0"]);
    expect(dsh.rows.map((r) => r.beyond)).toEqual(["1.4.0", undefined]);
    // 工单 #135 P17：DSH 登录未确认时不得标成绿点已检测到，须统一报未确认 + partial
    const dshUnc = agentEntry(
      machineConnections(machine([{ name: "deepseek", available: true, loggedIn: false, loginUnconfirmed: true, version: "1.4.0", dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0" } }]), now),
      "deepseek",
    )!;
    expect([dshUnc.state, dshUnc.text]).toEqual(["partial", "未确认 · 1.4.0"]);
    expect(c.rows.some((r) => r.title.includes("DeepSeek"))).toBe(false);
    expect(agentEntry(c, "codex")!.text).toBe("可以用");
    expect(agentEntry(c, "gemini")).toBeUndefined();
    // Stale: the entry is unknown, never "signed in" beside "unknown".
    const old = machineConnections(machine([{ name: "claude", available: true, loggedIn: true, checkedAt: timestampFromDate(new Date("2026-11-22T08:00:00Z")) }]), now);
    expect([agentEntry(old, "claude")!.state, agentEntry(old, "claude")!.text]).toEqual(["unknown", "状态未知"]);
  });

  test("a finding is not passed off as now: offline, or checked too long ago, it is unknown with when", () => {
    const off = machineConnections(machine([{ name: "codex", available: true, loggedIn: true }], { online: false }), now);
    expect(off.rows[0].state).toBe("unknown");
    expect(off.rows[0].lacks).toContain("上次知道的是「可以用」");
    const old = machineConnections(machine([{ name: "codex", available: true, loggedIn: true, checkedAt: timestampFromDate(new Date("2026-11-22T08:00:00Z")) }]), now);
    expect(old.rows[0].state).toBe("unknown");
    expect(old.rows[0].lacks).toContain("之后没再确认");
  });

  // UI 普查: one never checked has no "last checked" to tell: never 「上次检测是从未检测」.
  test("a finding never checked says so in a sentence of its own, reachable or not", () => {
    const never = machineConnections(machine([{ name: "codex", available: true, loggedIn: true, checkedAt: undefined }]), now);
    expect(never.rows[0].state).toBe("unknown");
    expect(never.rows[0].lacks).toBe("还没检测过：「可以用」没确认过");
    const away = machineConnections(machine([{ name: "codex", available: true, loggedIn: true, checkedAt: undefined }], { online: false }), now);
    expect(away.rows[0].lacks).toBe("机器暂时连不上，也还没检测过：「可以用」没确认过");
    for (const r of [never.rows[0], away.rows[0]]) expect(r.lacks).not.toMatch(/上次检测是|从未检测）|（从未检测/);
  });

  test("hidden and absent agents are left out; one found but signed out is missing", () => {
    const c = machineConnections(
      machine([
        { name: "kimi", available: false, problem: AgentProblem.NOT_FOUND },
        { name: "gemini", available: true, hidden: true },
        { name: "codex", available: true, loggedIn: false },
      ]),
      now,
    );
    expect(c.rows.map((r) => [r.id, r.state])).toEqual([["codex", "missing"]]);
  });

  test("an agent whose sign-in its check cannot tell is unconfirmed, tasks may go to it (工单 #112)", () => {
    const m = machine([{ name: "gemini", available: true, loggedIn: false, loginUnconfirmed: true, version: "0.9.0" }]);
    const r = machineConnections(m, now).rows[0];
    expect([r.state, r.text, r.fix]).toEqual(["unknown", "未确认", undefined]);
    expect(r.lacks).toContain("通过后会自动更新为已登录");
    expect(codingBotState(m, "gemini", now)!.usable).toBe("unverified");
  });

  // 审计 B / 工单 #135 P25: the dot is read from the presence enum, one colour per label on every page — "未确认" is
  // unconfirmed for DSH, Claude Code and an ACP agent alike (it was yellow for DSH, grey for the others), "已登录" signed
  // in whatever DSH's plugin makes its row's state, "状态未知" unknown.
  test("one presence per label: unconfirmed the same for DSH, Claude Code and ACP agents; signed in the same everywhere", () => {
    const presences = (agents: object[], over: Partial<Machine> = {}) => {
      const m = machine(agents, over);
      const c = machineConnections(m, now);
      return Object.fromEntries(
        [...new Set(c.rows.map((r) => r.agent))].map((a) => {
          const e = agentEntry(c, a)!;
          const b = codingBotState(m, a, now, c)!;
          // A bot's dot (sidebar, bot page) is its main row's (connections card, machine page).
          expect(b.presence).toBe(rowPresence(e.main));
          return [a, [b.word, b.presence]];
        }),
      );
    };
    const bridge = { state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0" };
    expect(
      presences([
        { name: "claude", available: true, loggedIn: false, loginUnconfirmed: true },
        { name: "deepseek", available: true, loggedIn: false, loginUnconfirmed: true, dshBridge: bridge },
        { name: "gemini", available: true, loggedIn: false, loginUnconfirmed: true },
      ]),
    ).toEqual({ claude: ["未确认", "unconfirmed"], deepseek: ["未确认", "unconfirmed"], gemini: ["未确认", "unconfirmed"] });
    expect(
      presences([
        { name: "claude", available: true, loggedIn: true },
        // Signed in with its plugin not running: its row is partial, its label and dot still "signed in".
        { name: "deepseek", available: true, loggedIn: true, dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_INSTALLED } },
        { name: "codex", available: true, loggedIn: true },
        { name: "kimi", available: true, loggedIn: false },
      ]),
    ).toEqual({ claude: ["已登录", "signedIn"], deepseek: ["已登录", "signedIn"], codex: ["可以用", "signedIn"], kimi: ["未登录", "signedOut"] });
    // Stale or its machine away: unknown, whatever it last said (unconfirmed included).
    expect(presences([{ name: "gemini", available: true, loggedIn: false, loginUnconfirmed: true }], { online: false })).toEqual({ gemini: ["状态未知", "unknown"] });
    // The plugin's own row: installed works, not running works partly.
    const rows = machineConnections(machine([{ name: "deepseek", available: true, loggedIn: true, dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_RUNNING, version: "0.3.0" } }]), now).rows;
    expect(rows.map((r) => [r.id, rowPresence(r)])).toEqual([["deepseek", "signedIn"], ["deepseek-bridge", "unconfirmed"]]);
    // Personal agents: online, or not known now.
    const client = (o: object) => ({ clientId: "c1", label: "ChatGPT", ...o }) as never;
    expect(personalBotState(client({ online: true }), now).presence).toBe("online");
    expect(personalBotState(client({ online: false }), now).presence).toBe("unknown");
  });

  test("bridge view with nothing known", () => {
    expect(bridgeView(undefined)).toBe("unknown");
  });
});

describe("agent categories", () => {
  const names = ["work-pc", "BigBox"];
  test("a coding agent on a machine follows the machine; a personal agent the account (所有者 2026-11-22)", () => {
    expect(grantCategory("DSH on work-pc", names)).toEqual({ category: "local", machine: "work-pc" });
    expect(grantCategory("client@BigBox", names)).toEqual({ category: "local", machine: "BigBox" });
    expect(grantCategory("Codex", names)).toEqual({ category: "local", machine: undefined });
    expect(grantCategory("Muse", names)).toEqual({ category: "personal" });
    expect(grantCategory("Grok Bot (cursor.com)", names)).toEqual({ category: "personal" });
    expect(grantCategory("Claude (claude.ai)", names)).toEqual({ category: "personal" });
    expect(grantCategory("Reviewer", names)).toEqual({ category: "personal" });
  });

  test("grants grouped: personal ones, and coding agents under the machine they run on", () => {
    const m = machine([]);
    const g = grantsByCategory(
      [
        { clientId: "a", label: "Muse" },
        { clientId: "b", label: "DSH on work-pc" },
        { clientId: "c", label: "Codex" },
        { clientId: "d", label: "Gone", revoked: true },
      ] as never,
      [m],
    );
    expect(g.personal.map((c) => c.clientId)).toEqual(["a"]);
    expect(g.local.get("m1")?.map((c) => c.clientId)).toEqual(["b"]);
    expect(g.local.get("")?.map((c) => c.clientId)).toEqual(["c"]);
  });
});

describe("signing Claude Code in from Aide (工单 #51)", () => {
  const claude = (login: object) => machineConnections(machine([{ name: "claude", available: true, loggedIn: false, login }]), now).rows.find((r) => r.id === "claude-cli")!;
  test("while it waits it offers to stop; it claims no browser, it tells the address and then the code (工单 #118)", () => {
    const r = claude({ state: AgentLoginState.WAITING });
    expect([r.state, r.text, r.fix]).toEqual(["checking", "正在登录…", "claudeLogin"]);
    expect(r.lacks).toContain("等它给出登录地址");
    expect(r.lacks).not.toContain("浏览器");
    expect(claude({ state: AgentLoginState.WAITING, url: "https://sign-in.example/oauth/authorize?x" }).lacks).toContain("在任意设备上打开下面的登录地址");
    expect(claude({ state: AgentLoginState.WAITING, url: "https://sign-in.example/oauth/authorize?x", codeSent: true }).lacks).toContain("正在核对");
  });
  test("one that failed, timed out or was cancelled says so, and can be tried again", () => {
    expect(claude({ state: AgentLoginState.FAILED, detail: "the browser was closed" }).lacks).toContain("the browser was closed");
    expect(claude({ state: AgentLoginState.TIMED_OUT }).lacks).toContain("15 分钟");
    expect(claude({ state: AgentLoginState.CANCELLED }).fix).toBe("claudeLogin");
  });
});

describe("Claude Code's sign-in is its command line's own (工单 #108)", () => {
  const state = (a: object) => {
    const m = machine([{ name: "claude", available: true, version: "2.1.330", desktop: { installed: true, signedIn: true }, ...a }]);
    const r = machineConnections(m, now).rows.find((x) => x.id === "claude-cli")!;
    return { r, bot: codingBotState(m, "claude", now)! };
  };
  test("signed in, signed out, and unconfirmed are three states; the desktop app signed in stands in for none", () => {
    expect(state({ loggedIn: true }).r.state).toBe("ok");
    const out = state({ loggedIn: false });
    expect([out.r.state, out.r.text, out.r.fix, out.bot.usable, out.bot.fix]).toEqual(["missing", "未登录", "claudeLogin", "no", "claudeLogin"]);
    const vague = state({ loggedIn: false, loginUnconfirmed: true });
    expect([vague.r.state, vague.r.text, vague.r.fix]).toEqual(["unknown", "未确认", "claudeLogin"]);
    expect(vague.r.lacks).toContain("不拿 Claude Desktop 的登录代替它");
    expect([vague.bot.word, vague.bot.usable, vague.bot.fix]).toEqual(["未确认", "unverified", "claudeLogin"]);
  });
  test("a session failed not signed in: the card points to signing it in from Aide, never to a terminal", () => {
    const f = create(FailureSchema, { kind: FailureKind.AUTH, message: "Not logged in · Please run /login" });
    expect(failureAdvice(f, "Claude Code", "claude")).toContain("点下面的登录按钮会给出登录地址");
    expect(failureAdvice(f, "Claude Code", "claude")).not.toContain("CLI");
  });
});

describe("the kind the owner set (工单 #52)", () => {
  const m = machine([]);
  test("wins over the name, everywhere; none set, the name tells", () => {
    expect(clientCategory({ label: "Muse", category: "local", categoryMachineId: "m1" }, [m])).toEqual({ category: "local", machine: "work-pc", set: true });
    expect(clientCategory({ label: "DSH on work-pc", category: "personal", categoryMachineId: "" }, [m])).toEqual({ category: "personal", machine: undefined, set: true });
    expect(clientCategory({ label: "DSH on work-pc", category: "", categoryMachineId: "" }, [m])).toEqual({ category: "local", machine: "work-pc", set: false });
    const g = grantsByCategory([{ clientId: "a", label: "Muse", category: "local", categoryMachineId: "m1" }] as never, [m]);
    expect(g.local.get("m1")?.map((c) => c.clientId)).toEqual(["a"]);
  });

  // 工单 #283: the plugin out of date is DSH's own word on the roster, with the way to install the new one — never a
  // silent PARTIAL; and one reminder for the moment its machine found it so.
  test("DSH's plugin out of date: 插件过旧 on its bot, the install its fix, one reminder a moment", () => {
    const at = timestampFromDate(new Date("2026-11-22T09:00:00Z"));
    const dshWith = (bridge: object, over: Partial<Machine> = {}) =>
      machine([{ name: "deepseek", available: true, loggedIn: true, version: "1.4.0", dshBridge: { latestVersion: "0.4.0", ...bridge } }], over);
    const old = dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0", outdated: true, outdatedSince: at });
    const b = codingBotState(old, "deepseek", now)!;
    expect([b.word, b.state, b.usable, b.presence, b.fix, b.alert]).toEqual(["插件过旧", "partial", "yes", "unconfirmed", "installBridge", "bridgeOutdated"]);
    expect(b.line).toBe("DSH 的 Aide 插件过旧（0.3.0，最新 0.4.0）：Aide 派的任务照常能跑，但接管不了你在 DSH Desktop 里自己开的会话。点「让 DSH 装好它」换上新版。");
    // An older machine says no outdated: compared here, the same way.
    expect(codingBotState(dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0" }), "deepseek", now)!.word).toBe("插件过旧");
    // The machine's word counts even where the versions alone would not say it.
    expect(bridgeView({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.4.0", latestVersion: "0.4.0", outdated: true } as never)).toBe("outdated");
    // Up to date, not running, or its machine away: no such word.
    expect(codingBotState(dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.4.0" }), "deepseek", now)!.word).toBe("已登录");
    expect(codingBotState(dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_RUNNING }), "deepseek", now)!.alert).toBeUndefined();
    const away = dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0", outdated: true, outdatedSince: at }, { online: false });
    expect(codingBotState(away, "deepseek", now)!.alert).toBeUndefined();
    expect(bridgeReminders([away])).toEqual([]);
    // Paused is the owner's own say: it stays the word.
    const paused = machine([{ name: "deepseek", available: true, loggedIn: true, pause: { until: at }, dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0", latestVersion: "0.4.0", outdated: true } }]);
    expect(codingBotState(paused, "deepseek", now)!.word).toBe("已暂停");

    // The reminder: one, keyed by the moment; told once, and not for a moment from before the first look.
    const [r] = bridgeReminders([old]);
    expect([r.key, r.version, r.latest, r.since?.toISOString()]).toEqual(["m1:" + String(at.seconds), "0.3.0", "0.4.0", "2026-11-22T09:00:00.000Z"]);
    const told = new Set<string>();
    const first = bridgeOutdatedNotices([old], told, new Date("2026-11-22T08:59:00Z"));
    expect(first).toEqual([{ key: r.key, machineId: "m1", title: "work-pc 上 DSH 的 Aide 插件过旧", body: "插件 0.3.0，最新 0.4.0：旧版接管不了 DSH 的会话。点这里去安装新版。" }]);
    told.add(first[0].key);
    expect(bridgeOutdatedNotices([old], told, new Date("2026-11-22T08:59:00Z"))).toEqual([]);
    expect(bridgeOutdatedNotices([old], new Set(), new Date("2026-11-22T09:30:00Z"))).toEqual([]);
    // A new moment (up to date in between, behind again) is a new reminder.
    const again = dshWith({ state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0", outdated: true, outdatedSince: timestampFromDate(new Date("2026-11-22T09:50:00Z")) });
    expect(bridgeOutdatedNotices([again], told, new Date("2026-11-22T08:59:00Z"))).toHaveLength(1);
    // Hidden DSH: nothing.
    const hidden = machine([{ name: "deepseek", hidden: true, available: true, dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.0", latestVersion: "0.4.0", outdated: true } }]);
    expect(bridgeReminders([hidden])).toEqual([]);
  });

  // 所有者 2026-12-22: a plugin that does not come up is under 需要你处理, and never a notification.
  test("DSH's plugin not coming up needs the owner, without a notification", () => {
    const dshWith = (offline: DSHBridgeOffline, agent: object = {}, over: Partial<Machine> = {}) =>
      machine([{ name: "deepseek", available: true, loggedIn: true, dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_NOT_RUNNING, installedVersion: "0.3.0", latestVersion: "0.7.0", offline }, ...agent }], over);
    const silent = DSHBridgeOffline.DSH_BRIDGE_OFFLINE_SILENT;
    const [r, ...more] = bridgesSilent([dshWith(silent)]);
    expect(more).toEqual([]);
    expect(r.machine.machineId).toBe("m1");
    expect(r.text).toContain("装的是 0.3.0，配套的是 0.7.0");
    expect(bridgeOutdatedNotices([dshWith(silent)], new Set())).toEqual([]);
    // DSH closed, waiting for its restart, just started, or not known: nothing the owner must see to here.
    for (const o of [DSHBridgeOffline.DSH_BRIDGE_OFFLINE_DSH_CLOSED, DSHBridgeOffline.DSH_BRIDGE_OFFLINE_RESTART, DSHBridgeOffline.DSH_BRIDGE_OFFLINE_STARTING, DSHBridgeOffline.DSH_BRIDGE_OFFLINE_UNKNOWN])
      expect(bridgesSilent([dshWith(o)])).toEqual([]);
    // Hidden or paused by the owner, or its machine away.
    expect(bridgesSilent([dshWith(silent, { hidden: true }), dshWith(silent, { pause: {} }), dshWith(silent, {}, { online: false })])).toEqual([]);
  });
});

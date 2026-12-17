import { create } from "@bufbuild/protobuf";
import { AgentStatusSchema } from "@aide/proto/machine";
import { describe, expect, test } from "vitest";
import { agentTiles, defaultModelChoice, withCatalogModels, folderName, isAbsolutePath, sameFolder, listedModel, modelChoices, modelEfforts, modelGroups, modelMaker, modelTag, modelTitle, platformTitle } from "./machines";

describe("machines", () => {
  test("models read as their agent names them, Claude's IDs as people call them", () => {
    const codex = create(AgentStatusSchema, { models: [{ id: "gpt-6-astra", name: "GPT-6 Astra" }, { id: "opus", name: "Opus" }] }).models;
    expect(modelTitle("gpt-6-astra", codex)).toBe("GPT-6 Astra");
    expect(modelTitle("opus", codex)).toBe("Opus");
    expect(modelTitle("claude-opus-5-5")).toBe("Opus 5.5");
    expect(modelTitle("claude-haiku-5-5")).toBe("Haiku 5.5");
    expect(modelTitle("claude-fable-5-1[1m]")).toBe("Fable 5.1 (1M)");
    expect(modelTitle("claude-sonnet-4-20250514")).toBe("Sonnet 4");
    expect(modelTitle("claude-3-5-sonnet-20241022")).toBe("claude-3-5-sonnet-20241022");
    expect(modelTitle("gemini-3-pro")).toBe("gemini-3-pro");
  });

  // 工单 #99: every model in a list is its specific model, as the machine found it; a family name alone never is one.
  test("model lists name each one's specific model", () => {
    const claude = create(AgentStatusSchema, {
      name: "claude",
      models: [
        { id: "opus", name: "Opus", resolved: "claude-opus-5-5" },
        { id: "fable", name: "Fable", resolved: "claude-fable-5-2" },
        { id: "sonnet[1m]", name: "Sonnet (1M context)", resolved: "claude-sonnet-5-5[1m]" },
        { id: "haiku", name: "Haiku" },
      ],
      own: { model: "claude-sonnet-5-5" },
    });
    expect(modelChoices("claude", claude.models)).toEqual([
      { value: "opus", title: "Opus 5.5", detail: "claude-opus-5-5", unknown: false },
      { value: "fable", title: "Fable 5.2", detail: "claude-fable-5-2", unknown: false },
      { value: "sonnet[1m]", title: "Sonnet 5.5 (1M)", detail: "claude-sonnet-5-5[1m]", unknown: false },
      { value: "haiku", title: "Haiku", detail: "", unknown: true }, // a Claude Code too old to say
    ]);
    expect(modelTitle("opus", claude.models)).toBe("Opus 5.5");
    // The default: the agent's own, named; the machine's default for it first.
    expect(defaultModelChoice(claude)).toEqual({ value: "claude-sonnet-5-5", title: "Sonnet 5.5", detail: "claude-sonnet-5-5", unknown: false });
    expect(defaultModelChoice({ ...claude, defaults: { $typeName: "aide.identity.v1.AgentDefaults", agent: "claude", model: "opus", effort: "", speed: 0, mode: "", project: "" } })?.title).toBe("Opus 5.5");
    expect(defaultModelChoice(create(AgentStatusSchema, { name: "claude" }))).toBeUndefined();
    // What a conversation runs, as the list has it; one not there is shown too, first.
    expect(listedModel("claude-opus-5-5", claude.models)).toBe("opus");
    expect(listedModel("claude-opus-4-1", claude.models)).toBe("claude-opus-4-1");
    expect(modelChoices("claude", claude.models, "claude-opus-4-1")[0]).toEqual({ value: "claude-opus-4-1", title: "Opus 4.1", detail: "claude-opus-4-1", unknown: false });
    // DSH's (an ACP agent's): its own names, its IDs read out.
    const dsh = [{ id: '["deepseek","deepseek-v4-pro"]', name: "DeepSeek V4 Pro (DeepSeek)" }, { id: "magpie/v4-flash", name: "" }].map((m) => create(AgentStatusSchema, { models: [m] }).models[0]);
    expect(modelChoices("deepseek", dsh)).toEqual([
      { value: '["deepseek","deepseek-v4-pro"]', title: "DeepSeek V4 Pro (DeepSeek)", detail: "deepseek/deepseek-v4-pro", unknown: false },
      { value: "magpie/v4-flash", title: "magpie/v4-flash", detail: "", unknown: false },
    ]);
    // One model by two lines of its provider is one entry, provider-first naming (工单 #117); a custom provider's in its own.
    const lines = [{ id: '["deepseek","deepseek-v4-flash"]', name: "DeepSeek · deepseek-v4-flash", source: "DeepSeek · DeepSeek Account" }, { id: '["magpie","group/deepseek-v4.1"]', name: "magpie · group/deepseek-v4.1", source: "magpie" }].map((m) => create(AgentStatusSchema, { models: [m] }).models[0]);
    expect(modelChoices("deepseek", lines).map((c) => [c.title, c.detail])).toEqual([
      ["DeepSeek · deepseek-v4-flash", "deepseek/deepseek-v4-flash · DeepSeek · DeepSeek Account"],
      ["magpie · group/deepseek-v4.1", "magpie/group/deepseek-v4.1 · magpie"],
    ]);
    expect(defaultModelChoice({ name: "deepseek", models: lines, own: { $typeName: "aide.identity.v1.AgentDefaults", agent: "", model: '["deepseek","deepseek-v4-flash"]', effort: "", speed: 0, mode: "", project: "" } })?.title).toBe("DeepSeek · deepseek-v4-flash");
  });

  test("platforms read as OS and architecture", () => {
    expect(platformTitle("darwin/arm64")).toBe("macOS · arm64");
    expect(platformTitle("linux/amd64")).toBe("Linux · amd64");
    expect(platformTitle("macos")).toBe("macOS");
    expect(platformTitle("plan9/386")).toBe("plan9 · 386");
    expect(platformTitle("")).toBe("");
  });

  test("agent tiles: ready, then not logged in, then the suggested missing ones", () => {
    const a = (name: string, available: boolean, loggedIn = false) => create(AgentStatusSchema, { name, available, loggedIn });
    const tiles = agentTiles([a("kimi", false), a("codex", true), a("gemini", true, true), a("claude", false), a("cursor", true, true)]);
    expect(tiles.map((t) => t.name)).toEqual(["cursor", "gemini", "codex", "claude"]);
  });
});

describe("project paths", () => {
  test("are absolute by their machine's platform", () => {
    expect(isAbsolutePath("/home/me/app", "linux/amd64")).toBe(true);
    expect(isAbsolutePath("C:\\code\\app", "linux/amd64")).toBe(false);
    expect(isAbsolutePath("C:\\code\\app", "windows/arm64")).toBe(true);
    expect(isAbsolutePath("d:/code/app", "windows/amd64")).toBe(true);
    expect(isAbsolutePath("\\\\nas\\share\\app", "windows/amd64")).toBe(true);
    expect(isAbsolutePath("/code/app", "windows/amd64")).toBe(false);
    expect(isAbsolutePath("code\\app", "windows/amd64")).toBe(false);
    expect(isAbsolutePath("~/code/app", "darwin/arm64")).toBe(true);
    expect(isAbsolutePath("~\\code\\app", "windows/amd64")).toBe(true);
  });
  test("name their last folder", () => {
    expect(folderName("/home/me/my-app/")).toBe("my-app");
    expect(folderName("C:\\code\\my-app")).toBe("my-app");
    expect(folderName("C:\\")).toBe("C:");
    expect(folderName("")).toBe("");
  });
  test("tell one folder written two ways (工单 #297)", () => {
    expect(sameFolder("D:\\Acme", "d:/Acme/")).toBe(true);
    expect(sameFolder("D:\\Acme", "D:\\acme")).toBe(true);
    expect(sameFolder("D:\\", "d:")).toBe(true);
    expect(sameFolder("\\\\nas\\share\\app", "\\\\NAS\\share/app\\")).toBe(true);
    expect(sameFolder("/home/me/app/", "/home/me/app")).toBe(true);
    expect(sameFolder("/home/me/App", "/home/me/app")).toBe(false);
    expect(sameFolder("D:\\Acme", "E:\\Acme")).toBe(false);
    expect(sameFolder("\\\\nas\\share", "\\nas\\share")).toBe(false);
  });
});

describe("modelGroups (工单 #136 P18)", () => {
  test("each provider once, in order, with its models' own IDs", () => {
    expect(
      modelGroups([
        { id: '["deepseek-official","deepseek-v4-flash"]', name: "DeepSeek · deepseek-v4-flash" },
        { id: '["magpie","gw-1"]', name: "" },
        { id: '["deepseek-account","deepseek-v4-flash"]', name: "DeepSeek · deepseek-v4-flash" },
        { id: "claude-opus-5-5", name: "" },
      ] as never),
    ).toEqual([
      { provider: "DeepSeek", models: ["deepseek-v4-flash"] },
      { provider: "magpie", models: ["gw-1"] },
      { provider: "", models: ["Opus 5.5"] },
    ]);
  });
});

// 工单 #180 C: with the model left at its default, the efforts are the default model's, not none.
describe("modelEfforts", () => {
  const e = ["low", "medium", "high", "xhigh", "max"];
  const agent = (own: string, defaults = "") =>
    create(AgentStatusSchema, {
      name: "claude",
      models: [
        { id: "opus", resolved: "claude-opus-5-5", efforts: e },
        { id: "haiku", resolved: "claude-haiku-5-5", efforts: [] },
      ],
      own: { model: own },
      defaults: { model: defaults },
    });
  const claude = agent("claude-opus-5-5");
  test("a chosen model's own", () => {
    expect(modelEfforts(claude, "opus")).toEqual(e);
    expect(modelEfforts(claude, "haiku")).toEqual([]);
    expect(modelEfforts(claude, "unlisted")).toEqual([]);
  });
  test("the default: the machine's, else the agent's own, by alias or by the model it resolves to", () => {
    expect(modelEfforts(claude)).toEqual(e);
    expect(modelEfforts(agent("claude-opus-5-5", "haiku"))).toEqual([]);
  });
  test("a default not listed: any listed model's", () => {
    expect(modelEfforts(agent(""))).toEqual(e);
    expect(modelEfforts(undefined)).toEqual([]);
  });

  // 工单 #187 返修: Antigravity's models are kept by where they were found, none machine-wide: its lists offer the
  // latest one found, and the model it then ran when none is chosen.
  test("an agent whose models are kept by where they were found offers the latest list found", () => {
    const a = create(AgentStatusSchema, {
      name: "antigravity",
      own: {},
      modelCatalogs: [
        { scope: "isolated", state: "session_required", observedAtUnixMs: 300n },
        { scope: "workspace:a", state: "known", observedAtUnixMs: 100n, models: [{ id: "gemini-3.8-flash" }], defaultModel: "gemini-3.8-flash" },
        { scope: "workspace:b", state: "known", observedAtUnixMs: 200n, models: [{ id: "gemini-3.8-flash" }, { id: "claude-opus-5-5" }], defaultModel: "gemini-3.8-flash" },
      ],
    });
    const w = withCatalogModels(a);
    expect(w.models.map((m) => m.id)).toEqual(["gemini-3.8-flash", "claude-opus-5-5"]);
    expect(w.own?.model).toBe("gemini-3.8-flash");
    expect(defaultModelChoice(w)?.value).toBe("gemini-3.8-flash");
    // Machine-wide models stand; no catalog found any: as it is.
    const c = create(AgentStatusSchema, { models: [{ id: "opus" }], modelCatalogs: [{ state: "known", models: [{ id: "x" }] }] });
    expect(withCatalogModels(c).models.map((m) => m.id)).toEqual(["opus"]);
    const none = create(AgentStatusSchema, { modelCatalogs: [{ state: "unknown" }] });
    expect(withCatalogModels(none).models).toEqual([]);
    expect(withCatalogModels(undefined)).toBeUndefined();
  });
});

describe("modelTag and modelMaker (the composer's model mark, as the phone's)", () => {
  test("the word that sets a model apart, with its version only when another reads the same", () => {
    expect(modelTag("gemini-4-carbon")).toBe("Carbon");
    expect(modelTag("Google · gemini-4-neon")).toBe("Neon");
    expect(modelTag("Opus 5.5", ["Opus 5.5", "Sonnet 5.5"])).toBe("Opus");
    expect(modelTag("Opus 5.5", ["Opus 5.5", "Opus 4.1"])).toBe("Opus 5.5");
    expect(modelTag("DeepSeek-V4.1-Flash")).toBe("Flash");
    expect(modelTag('["deepseek","deepseek-v4-pro"]')).toBe("Pro");
    expect(modelTag("Sonnet 5.5 (1M)")).toBe("Sonnet");
    expect(modelTag("gpt-6-astra")).toBe("Astra");
    expect(modelTag("")).toBe("");
  });
  test("whose model it is, as the app's logos have them", () => {
    expect(modelMaker("gemini-4-carbon Gemini 4 Carbon")).toBe("gemini");
    expect(modelMaker("opus claude-opus-5-5 Opus 5.5")).toBe("claude");
    expect(modelMaker("Sonnet 5.5")).toBe("claude");
    expect(modelMaker("gpt-6-astra")).toBe("codex");
    expect(modelMaker("o3")).toBe("codex");
    expect(modelMaker('["deepseek","deepseek-v4-pro"]')).toBe("deepseek");
    expect(modelMaker("kimi-k2")).toBe("kimi");
    expect(modelMaker("magpie/group/v4.1")).toBeUndefined();
  });
});

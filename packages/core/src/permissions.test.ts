import { describe, expect, test } from "vitest";
import { aboveProject, hasPermissionPresets, modeChoice, modeLabel, projectPreset, withinProject } from "./permissions";

const modes = [{ id: "read-only", name: "read-only" }, { id: "workspace-write", name: "Workspace" }, { id: "danger-full-access", name: "" }, { id: "plan", name: "Plan" }];
const biz = { projectId: "project-2", name: "报表", dshPreset: "read-only" };

describe("DSH's permission presets (工单 #89 / #218)", () => {
  test("standard presets get localized labels regardless of agent name; non-presets keep their own names", () => {
    expect(modes.map((m) => modeLabel("deepseek", m))).toEqual(["仅可查看", "工作区内修改", "完全权限", "Plan"]);
    expect(modeLabel("codex", { id: "read-only", name: "Read Only" })).toBe("仅可查看");
    expect(modeLabel("gemini", { id: "workspace-write", name: "workspace-write" })).toBe("工作区内修改");
    expect(modeLabel("codex", { id: "custom-mode", name: "Custom Mode" })).toBe("Custom Mode");
    // 工单 #180 C: Claude Code offers the presets too.
    expect(modeLabel("claude", { id: "workspace-write", name: "workspace-write" })).toBe("工作区内修改");
    expect(hasPermissionPresets(modes.slice(0, 3))).toBe(true);
    expect(hasPermissionPresets(modes)).toBe(false);
    expect(hasPermissionPresets([])).toBe(false);
  });

  test("a project's preset is its DSH sessions' default, its Claude Code sessions', and any preset-mode agent's", () => {
    expect(projectPreset("deepseek", biz)).toBe("read-only");
    expect(projectPreset("gemini", biz, modes.slice(0, 3))).toBe("read-only");
    expect(projectPreset("gemini", biz, [{ id: "plan" }])).toBe("");
    expect(projectPreset("claude", biz)).toBe("read-only"); // 工单 #200: its ceiling, and its default
    expect(projectPreset("claude", { dshPreset: "plan" })).toBe(""); // a DSH preset that is none of the three
    expect(projectPreset("deepseek", { dshPreset: "" })).toBe("");
  });

  test("a choice above the project's preset is said so; at or below it, or the default, is not", () => {
    expect(aboveProject("deepseek", "danger-full-access", "read-only")).toBe(true);
    expect(aboveProject("deepseek", "workspace-write", "read-only")).toBe(true);
    expect(aboveProject("deepseek", "read-only", "workspace-write")).toBe(false);
    expect(aboveProject("deepseek", "", "read-only")).toBe(false);
    expect(aboveProject("deepseek", "plan", "read-only")).toBe(true); // can't be told apart: said, never silent
    expect(aboveProject("claude", "bypassPermissions", "read-only")).toBe(true);
    expect(modeChoice("deepseek", "", biz, modes)).toMatchObject({ defaultLabel: "项目默认：仅可查看", above: undefined });
    expect(modeChoice("deepseek", "danger-full-access", biz, modes).above).toBe("比项目「报表」定的 DSH 权限「仅可查看」高：这次会按你选的「完全权限」来");
    expect(modeChoice("claude", "", biz, modes)).toMatchObject({ defaultLabel: "项目默认：仅可查看", above: undefined });
  });
});

describe("Claude Code's own modes (工单 #200)", () => {
  const cc = [{ id: "default", name: "Manual" }, { id: "acceptEdits", name: "Accept edits" }, { id: "plan", name: "Plan" }, { id: "auto", name: "Auto" }, { id: "dontAsk", name: "Don't Ask" }, { id: "bypassPermissions", name: "Bypass Permissions" }];

  test("named as Aide names them, auto among them", () => {
    expect(cc.map((m) => modeLabel("claude", m))).toEqual(["手动（逐项询问）", "自动接受编辑", "计划模式", "自动模式", "不询问（要问的一律拒绝）", "跳过权限检查"]);
    expect(modeLabel("codex", { id: "auto", name: "Auto" })).toBe("Auto");
  });

  test("the project's preset is their ceiling: past it is said, and can't be chosen", () => {
    expect(cc.filter((m) => withinProject("claude", m.id, "read-only")).map((m) => m.id)).toEqual(["default", "plan", "dontAsk"]);
    expect(cc.filter((m) => withinProject("claude", m.id, "workspace-write")).map((m) => m.id)).toEqual(["default", "acceptEdits", "plan", "dontAsk"]);
    expect(cc.every((m) => withinProject("claude", m.id, ""))).toBe(true);
    expect(modeChoice("claude", "", biz, cc).above).toBeUndefined(); // none chosen starts in the project's preset
    const c = modeChoice("claude", "auto", { ...biz, dshPreset: "workspace-write" }, cc);
    expect(c.above).toBe("项目「报表」给 Claude Code 定的权限上限是「工作区内修改」，「自动模式」越过了它：这样开不了会话。请改选上限以内的模式，或在项目里放宽权限");
    expect(c.within("auto")).toBe(false);
    expect(c.within("acceptEdits")).toBe(true);
    expect(modeChoice("claude", "auto", undefined, cc).above).toBeUndefined();
  });
});

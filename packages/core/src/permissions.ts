import { t } from "./i18n";

// DSH's permission presets (工单 #89): DSH's own, as they are — none made up by Aide. A session's preset is one of its
// parameters (DSH's modes, chosen as it starts); a project can have one its DSH sessions start with when none is chosen
// (Project.dshPreset). Other agents keep their own modes, untouched by this — but Claude Code, whose sessions the project's
// preset holds (工单 #200): they start in it when none is chosen, and none goes past it.

/** DSH's name among the coding agents. */
export const dshAgent = "deepseek";

/** Coding agents that use the three-tier permission presets (DSH + Antigravity, 工单 #89 / #111). */
export const usesPermissionPresets = (agent: string) => agent === dshAgent || agent === "antigravity";

/** DSH's own presets (@deepseek-ai/dsh-permission-presets), least allowed first; any other its configuration has keeps its name. */
const dshPresets = ["read-only", "workspace-write", "danger-full-access"] as const;
export type DSHPreset = (typeof dshPresets)[number];
export const isDSHPreset = (id: string): id is DSHPreset => (dshPresets as readonly string[]).includes(id);

/** Whether an agent's offered modes are the standard three-tier permission presets (工单 #218: data-driven label & controls). */
export function hasPermissionPresets(modes: readonly { id: string }[]): boolean {
  return modes.length > 0 && modes.every((m) => isDSHPreset(m.id));
}

/** Claude Code's own modes (工单 #200), by the ids its CLI takes, and the preset each lets it act within unasked. */
const claudeModeTiers = {
  default: "read-only",
  plan: "read-only",
  dontAsk: "read-only",
  acceptEdits: "workspace-write",
  auto: "danger-full-access",
  bypassPermissions: "danger-full-access",
} as const satisfies Record<string, DSHPreset>;
type ClaudeMode = keyof typeof claudeModeTiers;
const isClaudeMode = (id: string): id is ClaudeMode => Object.hasOwn(claudeModeTiers, id);

/** A mode as people call it: any standard preset by its localized name ("仅可查看"), else Claude's own mode, else its agent's name or id. */
export function modeLabel(agent: string, m: { id: string; name?: string }): string {
  if (isDSHPreset(m.id)) return t(`dshPreset.${m.id}`);
  if (agent === "claude" && isClaudeMode(m.id)) return t(`claudeMode.${m.id}`);
  return m.name || m.id;
}

/** The preset a project's preset-based sessions start with when none is chosen, and its Claude Code sessions' too ("": agent's own); "" for another agent. */
export function projectPreset(agent: string, p?: { dshPreset?: string }, modes: readonly { id: string }[] = []): string {
  const preset = p?.dshPreset ?? "";
  if (agent === "claude") return isDSHPreset(preset) ? preset : "";
  return usesPermissionPresets(agent) || hasPermissionPresets(modes) ? preset : "";
}

/** Whether a Claude Code mode ("": its default, full access) stays within a project's preset (工单 #200). */
export function withinProject(agent: string, mode: string, preset: string): boolean {
  if (agent !== "claude" || !isDSHPreset(preset)) return true;
  const m = mode || "danger-full-access";
  const tier = isDSHPreset(m) ? m : isClaudeMode(m) ? claudeModeTiers[m] : undefined;
  return tier !== undefined && dshPresets.indexOf(tier) <= dshPresets.indexOf(preset);
}

/** Whether a session's mode allows more than its project's preset: a preset further down the list, or one that can't be told apart. */
export function aboveProject(agent: string, mode: string, preset: string, modes: readonly { id: string }[] = []): boolean {
  if (agent === "claude") return Boolean(mode) && !withinProject(agent, mode, preset);
  if (!(usesPermissionPresets(agent) || hasPermissionPresets(modes)) || !mode || !preset || mode === preset) return false;
  const a = isDSHPreset(mode) ? dshPresets.indexOf(mode) : -1;
  const b = isDSHPreset(preset) ? dshPresets.indexOf(preset) : -1;
  return a < 0 || b < 0 || a > b;
}

/**
 * What a box handing work to agent says of its mode next to the project's preset (工单 #89: never past it silently):
 * the "default" choice is the project's preset, named; a choice above it is said so before the task starts — for Claude
 * Code, that it can't start so (工单 #200: the project's preset is its ceiling).
 */
export function modeChoice(agent: string, mode: string, project: { name?: string; projectId: string; dshPreset?: string } | undefined, modes: readonly { id: string; name?: string }[]) {
  const preset = projectPreset(agent, project, modes);
  const name = (id: string) => modeLabel(agent, modes.find((m) => m.id === id) ?? { id });
  const vars = { project: project?.name?.trim() || project?.projectId || "", preset: name(preset), mode: name(mode) };
  return {
    /** The default choice's label, when the project sets one ("项目默认：仅可查看"); undefined: the box's own. */
    defaultLabel: preset ? t("permission.projectDefault", { preset: name(preset) }) : undefined,
    /** Said over the box when the choice is above the project's. */
    above: aboveProject(agent, mode, preset, modes) ? t(agent === "claude" ? "permission.aboveCeiling" : "permission.above", vars) : undefined,
    /** Whether a mode can be chosen here: for Claude Code, one within the project's preset (工单 #200). */
    within: (id: string) => withinProject(agent, id, preset),
  };
}

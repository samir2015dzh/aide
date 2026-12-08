/** The coding agents a grant can name; matches machine.AgentNames in aided. */
export const codingAgentIds: readonly string[] = [
  "claude",
  "codex",
  "gemini",
  "antigravity",
  "cursor",
  "copilot",
  "opencode",
  "qwen",
  "goose",
  "auggie",
  "kimi",
  "kiro",
  "qoder",
  "qodercn",
  "deepseek",
  "codebuddy",
  "grok",
  "pi",
  "omp",
  "zcode",
  "mcode",
];

const titles = new Map([
  ["claude", "Claude Code"],
  ["codex", "Codex"],
  ["gemini", "Gemini CLI"],
  ["antigravity", "Antigravity"],
  ["cursor", "Cursor CLI"],
  ["copilot", "Copilot CLI"],
  ["opencode", "OpenCode"],
  ["qwen", "Qwen Code"],
  ["goose", "Goose"],
  ["auggie", "Augment"],
  ["kimi", "Kimi Code"],
  ["kiro", "Kiro CLI"],
  ["qoder", "Qoder"],
  ["qodercn", "Qoder (CN)"],
  ["deepseek", "DSH"],
  ["codebuddy", "CodeBuddy Code"],
  ["grok", "Grok"],
  ["pi", "Pi"],
  ["omp", "oh-my-pi"],
  ["zcode", "ZCode"],
  ["mcode", "MiniMax Code"],
]);

const shortTitles = new Map([
  ["claude", "Claude"],
  ["copilot", "Copilot"],
  ["codebuddy", "CodeBuddy"],
  ["gemini", "Gemini"],
  ["cursor", "Cursor"],
  ["kimi", "Kimi"],
  ["kiro", "Kiro"],
  ["qodercn", "Qoder CN"],
  ["mcode", "MiniMax"],
]);

/** A coding agent's name, by the id a grant names; an unknown id as it is. */
export function codingAgentTitle(name: string): string {
  return titles.get(name) ?? name;
}

/** The short name of a coding agent, for dense lines. */
export function codingAgentShort(name: string): string {
  return shortTitles.get(name) ?? codingAgentTitle(name);
}

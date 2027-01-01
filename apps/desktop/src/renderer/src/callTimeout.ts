// How long a call to aided may take before the page gives up on it (工单 #297 #37): without a limit, aided or a link
// that hangs left the box "sending" for good, and nothing more could be sent. Streams (watching, a session's events,
// a tool's output, moving a session) are never limited; nor are the calls whose work may rightly take minutes
// (installing or updating, signing in, testing an agent, asking a model, git work on a machine, reading a large diff or
// file), nor one that carries files (up to 32 MB, sent on to another machine over a slow link). No imports, so
// `node --test` loads this file.

export const callTimeoutMs = 60_000;

const long = new Set([
  "SignIn", "LogIn", "Setup", "AddProfile", "SwitchProfile", "LogInLocalCLI", "EraseEverything", "FinishErase",
  "CheckAgents", "TestMachineAgent", "StartMachineAgentLogin", "ChangeMachineAgentAccount", "TestMachineCustomAgent",
  "InstallMachineACPRegistryAgent", "UpdateMachineAgent", "UpdateMachine", "PrepareDSHBridge", "InstallDSHBridge",
  "TalkToPersona", "RunMiniAssistant", "AssistWorkflowEdit", "WarmSessionCache", "TriggerQuotaRecovery", "StartChancellorGoal",
  "PushSession", "ForkSession", "StartSideChat", "RollbackSession", "PreviewSessionRollback", "HandoffSession", "RestartSession", "ImportCLISession", "ContinueClaudeSession",
  "GetSessionPullRequest", "GetDiagnostics", "GetDiff", "ReadAttachment", "AddProject", "ListMachineRepos",
  "CheckRoomMembers", "TestHook", "CheckWake", "OpenWakeLink",
]);

/** Whether a call's request carries a file's bytes (a message's attachments, at any depth a request puts them). */
function carriesFiles(v: unknown, depth = 0): boolean {
  if (v instanceof Uint8Array) return v.length > 0;
  if (depth > 4 || v === null || typeof v !== "object") return false;
  return (Array.isArray(v) ? v : Object.values(v)).some((x) => carriesFiles(x, depth + 1));
}

/** The limit for a single call of this method (its name in the service) with this request; undefined: none. */
export function unaryTimeout(method: string, input: unknown): number | undefined {
  return long.has(method) || carriesFiles(input) ? undefined : callTimeoutMs;
}

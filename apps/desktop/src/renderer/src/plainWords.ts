// What the machine says in its own codes, said to people (工单 #291 #65): each known code is a key of
// words in the locales; one this app doesn't know is the generic "other", never the code itself.

/** Why a session's prompt cache went cold (cachewarm.rs): composer.telemetry.dropCause.<this>. */
export function dropCause(cause: string): "model_switch" | "compaction_or_truncation" | "ttl_idle_expiry" | "prefix_drift" | "other" {
  return cause === "model_switch" || cause === "compaction_or_truncation" || cause === "ttl_idle_expiry" || cause === "prefix_drift" ? cause : "other";
}

/** Why a session's cache can't be read (cachewarm.rs, agyapp/stats.rs): composer.telemetry.cacheWhy.<this>. */
export function cacheUnavailable(reason: string): "notYet" | "noTime" | "other" {
  if (reason === "no token usage or request timestamp recorded yet") return "notYet";
  if (reason === "last request timestamp unavailable" || reason === "request timestamp unavailable in archive") return "noTime";
  return "other";
}

/**
 * A usage window by its key, as common:usageWindow.<key> with its count: five_hour, seven_day, a day, N minutes,
 * the week of one model (seven_day_opus); anything else "other".
 */
export function usageWindow(key: string): { key: "fiveHour" | "week" | "day" | "minutes" | "weekOf" | "other"; count?: number; model?: string } {
  if (key === "five_hour") return { key: "fiveHour" };
  if (key === "seven_day") return { key: "week" };
  if (key === "window_1440m") return { key: "day" };
  const m = /^window_(\d+)m$/.exec(key);
  if (m && Number(m[1]) > 0) return { key: "minutes", count: Number(m[1]) };
  const w = /^seven_day_(opus|sonnet)$/.exec(key);
  if (w) return { key: "weekOf", model: w[1][0].toUpperCase() + w[1].slice(1) };
  return { key: "other" };
}

/** A warm-up record's window ("Gemini Models · seven_day", or the key alone; quotawarm.rs window_id): its group and key. */
export function warmupWindow(id: string): { group: string; key: string } {
  const at = id.lastIndexOf(" · ");
  return at < 0 ? { group: "", key: id } : { group: id.slice(0, at), key: id.slice(at + 3) };
}

/** Where a model list came from (acp/models.rs): firstrun:prepare.catalogFrom.<this>. */
export function catalogSource(source: string): "acp_initialize" | "acp_options" | "acp_session" | "acp_update" | "none" | "other" {
  if (source === "") return "none";
  return source === "acp_initialize" || source === "acp_options" || source === "acp_session" || source === "acp_update" ? source : "other";
}

/**
 * Whose a model list is (acp/session.rs model_scope): a probe with no project, a folder, or one task ("project/session").
 */
export function catalogScope(scope: string): { kind: "isolated" } | { kind: "workspace" } | { kind: "session"; projectId: string; sessionId: string } | { kind: "other" } {
  if (scope === "isolated") return { kind: "isolated" };
  if (scope.startsWith("workspace:")) return { kind: "workspace" };
  const at = scope.indexOf("/");
  if (at > 0 && at < scope.length - 1) return { kind: "session", projectId: scope.slice(0, at), sessionId: scope.slice(at + 1) };
  return { kind: "other" };
}

import { Code, ConnectError } from "@connectrpc/connect";

// Whether an error says the session is gone (工单 #297 #35): its machine answered and keeps no such session. Not when
// the machine could not be reached or answered something else, for then the session may well be there.

/**
 * The error a session's machine answers for a session it keeps not: keyed session_not_found (the error's
 * ErrorReason keys, `reasons`), or an older machine's, with no key, worded the same.
 */
export function sessionGone(e: unknown, sessionId: string, reasons: (e: ConnectError) => string[] = () => []): boolean {
  if (!(e instanceof ConnectError) || e.code !== Code.NotFound) return false;
  return reasons(e).includes("session_not_found") || e.rawMessage === `session ${sessionId} not found`;
}

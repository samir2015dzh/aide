import { Code, ConnectError } from "@connectrpc/connect";

/** A failure the app words itself, for people (工单 #223): said as it is. */
export class UserError extends Error {}

/**
 * What a failure is, for the words it is said in (工单 #223): what was worded for people (by this app, or by aided,
 * whose errors are), the background service out of reach, or anything else — a slip of the app's own code, whose
 * text (a TypeError, a stack's message) is never shown, only logged.
 */
export type ErrorKind = { kind: "said"; text: string } | { kind: "unreachable" } | { kind: "unexpected" };

const networkRE = /failed to fetch|networkerror|load failed|econnrefused|enotfound|socket hang up/i;

/**
 * aided's own words that are not for people (工单 #235): an internal id (a client's, machine's, grant's, session's),
 * a transport's or the system's error, a chain of wrapped Go errors. Said as an error, its detail logged.
 */
const internalIdRE = /\b[cmgs]_[0-9a-z_]{10,}\b/i;
const systemRE = /dial tcp|i\/o timeout|\bEOF\b|context deadline exceeded|context canceled|rpc error|panic:|goroutine \d|exit status \d|no such file or directory|connection refused|connection reset/i;
export function looksInternal(text: string): boolean {
  return internalIdRE.test(text) || systemRE.test(text) || text.split(": ").length > 3;
}

export function errorKind(e: unknown): ErrorKind {
  if (e instanceof UserError) return { kind: "said", text: e.message };
  if (typeof e === "string") return { kind: "said", text: e };
  if (e instanceof ConnectError) {
    // The transport failing (its words are the browser's, not aided's).
    if ((e.code === Code.Unknown || e.code === Code.Unavailable) && networkRE.test(e.rawMessage)) return { kind: "unreachable" };
    // This page gave up waiting (工单 #297 #37: a call's limit): no answer came back, as when out of reach.
    if (e.code === Code.DeadlineExceeded && e.rawMessage === "the operation timed out") return { kind: "unreachable" };
    if (e.code === Code.Canceled) return { kind: "unexpected" };
    if (looksInternal(e.rawMessage)) return { kind: "unexpected" };
    return { kind: "said", text: e.rawMessage };
  }
  return { kind: "unexpected" };
}

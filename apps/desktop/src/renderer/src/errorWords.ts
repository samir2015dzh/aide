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

export function errorKind(e: unknown): ErrorKind {
  if (e instanceof UserError) return { kind: "said", text: e.message };
  if (typeof e === "string") return { kind: "said", text: e };
  if (e instanceof ConnectError) {
    // The transport failing (its words are the browser's, not aided's).
    if ((e.code === Code.Unknown || e.code === Code.Unavailable) && networkRE.test(e.rawMessage)) return { kind: "unreachable" };
    if (e.code === Code.Canceled) return { kind: "unexpected" };
    return { kind: "said", text: e.rawMessage };
  }
  return { kind: "unexpected" };
}

// The account a coding agent is signed in to, and switching it from Aide (工单 #238): the parts of its entry that
// decide, without React.

import type { AgentLogin, AgentStatus } from "@aide/proto/machine";

// AgentLoginState's values (proto/aide/machine/v1/machine.proto), by number: the enum isn't imported, so that
// node --test loads this file as the other page logic.
const WAITING = 1;
const SUCCEEDED = 2;

/** Its entry has the signed-in account and the switch (工单 #238): an agent Aide signs in itself (Claude Code, Antigravity). */
export const signsInFromAide = (a: Pick<AgentStatus, "available" | "capabilities">) => a.available && !!a.capabilities?.loginInAide;

/**
 * What its entry says of the account it is signed in to, as an i18n key: the account the agent itself names; signed
 * out; or, signed in (or not confirmed), that the agent names none (Antigravity's server never does; Claude Code
 * doesn't with an API key) — said so, never left blank.
 */
export function accountKey(a: Pick<AgentStatus, "name" | "loggedIn" | "loginUnconfirmed" | "signedInAs">) {
  if (a.signedInAs) return "relogin.as" as const;
  if (!a.loggedIn && !a.loginUnconfirmed) return "relogin.signedOut" as const;
  return a.name === "antigravity" ? ("relogin.unsaidAntigravity" as const) : ("relogin.unsaidClaude" as const);
}

/** Its sign-in from Aide when it is a relogin (AgentLogin.relogin): its progress and outcome, shown where it was asked. */
export const reloginOf = (a: Pick<AgentStatus, "login">): AgentLogin | undefined => (a.login?.relogin ? a.login : undefined);

export const reloginWaiting = (a: Pick<AgentStatus, "login">) => reloginOf(a)?.state === WAITING;

/** How long what came of a relogin stays said on its entry once it ended. */
const outcomeFor = 30 * 60_000;

/** The relogin to show on its entry: under way, or ended within the last half hour (no old outcome passing for news). */
export function reloginShown(a: Pick<AgentStatus, "login">, now: Date): AgentLogin | undefined {
  const l = reloginOf(a);
  const ended = l?.endedAt ? Number(l.endedAt.seconds) * 1000 : 0;
  return l && (l.state === WAITING || now.getTime() - ended < outcomeFor) ? l : undefined;
}

/**
 * The default model the last relogin found the new account no longer offers, while it is still the machine's default
 * for the agent (once changed, nothing to say); "" otherwise.
 */
export function goneModel(a: Pick<AgentStatus, "login" | "defaults">): string {
  const l = reloginOf(a);
  return l?.state === SUCCEEDED && l.modelGone && a.defaults?.model === l.modelGone ? l.modelGone : "";
}

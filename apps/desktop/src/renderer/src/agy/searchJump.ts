// Pending jump-to-match target for Antigravity cross-session search hits (工单 #208).

export interface SessionJumpTarget {
  sessionId: string;
  eventSeq?: bigint;
  turn?: number;
  stepIndex?: number;
  nonce: number;
}

let pendingJump: SessionJumpTarget | undefined;
const subs = new Set<() => void>();

export function setPendingSessionJump(target: SessionJumpTarget | undefined) {
  pendingJump = target;
  subs.forEach((fn) => fn());
}

export function peekSessionJump(sessionId: string): SessionJumpTarget | undefined {
  return pendingJump?.sessionId === sessionId ? pendingJump : undefined;
}

export function consumeSessionJump(sessionId: string): SessionJumpTarget | undefined {
  if (pendingJump?.sessionId !== sessionId) return undefined;
  const got = pendingJump;
  pendingJump = undefined;
  return got;
}

export function subscribeSessionJump(fn: () => void): () => void {
  subs.add(fn);
  return () => void subs.delete(fn);
}

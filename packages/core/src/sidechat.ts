import { SessionStatus, type SessionEvent } from "@aide/proto/session";
import { groupSteps, turnTexts } from "./steps";
import { failureHeadline } from "./text";
import { isInterruption, transcript } from "./transcript";

// A side chat's conversation as its panel shows it: what was asked and what was answered, no more.

/** reply: under a finished answer's last words, the whole of it, to quote or copy. */
export type SideRow = { key: string } & (
  | { kind: "user"; text: string }
  | { kind: "agent"; text: string; reply?: string }
  | { kind: "failed"; why: string }
  | { kind: "stopped" }
);

/** Whether it is answering: as its last status says; one just begun, whose status has not come, is. */
export function sideAnswering(events: readonly SessionEvent[]): boolean {
  const last = events.findLast((e) => e.kind.case === "status" && e.kind.value.status !== SessionStatus.UNSPECIFIED);
  const status = last?.kind.case === "status" ? last.kind.value.status : SessionStatus.QUEUED;
  return status !== SessionStatus.IDLE && status !== SessionStatus.CRASHED && status !== SessionStatus.ARCHIVED;
}

/** Its rows; agent: who answers, by its title, for why it did not. */
export function sideRows(events: SessionEvent[], busy: boolean, agent: string): SideRow[] {
  const steps = groupSteps(transcript(events, busy));
  const replies = turnTexts(steps, busy);
  const out: SideRow[] = [];
  let why: string | undefined;
  // A turn that failed says why once, at its end, whatever it told on the way.
  const end = (seq: bigint) => {
    if (why !== undefined) out.push({ key: `f${seq}`, kind: "failed", why });
    why = undefined;
  };
  for (const it of steps) {
    const key = String(it.seq);
    if (it.kind === "turn") end(it.seq);
    else if (it.kind === "user") out.push({ key, kind: "user", text: it.text });
    else if (it.kind === "agent" && it.text.trim() !== "") out.push({ key, kind: "agent", text: it.text, reply: replies.get(it.seq)?.reply });
    else if (it.kind === "error") why = failureHeadline(it.error.failure?.kind ?? 0, agent, it.error.failure?.provider);
    else if (it.kind === "turnEnd" && it.end.isError) {
      if (isInterruption(it.end.failure)) out.push({ key, kind: "stopped" });
      else why = failureHeadline(it.end.failure?.kind ?? 0, agent, it.end.failure?.provider);
    } else if (it.kind === "turnEnd") why = undefined; // it got there after all
  }
  if (!busy) end(events.at(-1)?.seq ?? 0n);
  return out;
}

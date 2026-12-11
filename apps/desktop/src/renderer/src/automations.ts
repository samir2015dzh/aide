import type { TFunction } from "i18next";
import type { Automation, AutomationRun, AutomationSchedule } from "@aide/proto/machine";
import type { AutomationZone } from "@aide/proto/local";

// Automations (工单 #189, docs/automations.md) in words: their schedules,
// which are in their machine's own local time zone, and their last runs.
// The numbers are aide.machine.v1's enums (AutomationSchedule.Kind and
// AutomationRun.Outcome), spelled here so this file loads without them.

export const kinds = ["hourly", "daily", "weekdays", "weekly"] as const;
export type KindName = (typeof kinds)[number];

/** The kind's name; undefined for none. */
export function kindName(kind: number): KindName | undefined {
  return kinds[kind - 1];
}

/** The kind's number, as AutomationSchedule.Kind has it. */
export function kindNumber(name: KindName): number {
  return kinds.indexOf(name) + 1;
}

export type OutcomeName = "started" | "failed" | "missed" | "skipped";

/** What became of a run; undefined for none. */
export function outcomeName(run: Pick<AutomationRun, "outcome"> | undefined): OutcomeName | undefined {
  return run ? (["started", "failed", "missed", "skipped"] as const)[run.outcome - 1] : undefined;
}

/**
 * How a run in an automation's run history went (工单 #275), in a word: one that did not start says why it did not
 * (failed to start, missed, skipped); one that started says how its session's turn ended, or that it runs still.
 */
export type RunResult = "succeeded" | "failed" | "interrupted" | "running" | "startFailed" | "missed" | "skipped";

/** FailureKind.INTERRUPTED (aide.session.v1). */
const interrupted = 17;

export function runResult(run: Pick<AutomationRun, "outcome" | "endedAt" | "failure">): RunResult {
  switch (run.outcome) {
    case 2:
      return "startFailed";
    case 3:
      return "missed";
    case 4:
      return "skipped";
  }
  if (!run.endedAt) return "running";
  if (run.failure === interrupted) return "interrupted";
  return run.failure ? "failed" : "succeeded";
}

/** The tone of a run's result: its badge's colour. */
export function runTone(r: RunResult): "green" | "red" | "orange" | "accent" | "gray" {
  switch (r) {
    case "succeeded":
      return "green";
    case "failed":
    case "startFailed":
      return "red";
    case "missed":
      return "orange";
    case "running":
      return "accent";
  }
  return "gray";
}

/** A day of the week, 0 (Sunday) to 6, as AutomationSchedule.weekday has it. */
export type Day = 0 | 1 | 2 | 3 | 4 | 5 | 6;

const pad = (n: number) => String(n).padStart(2, "0");

/** "09:05": a time of day on a 24-hour clock. */
export function clock(hour: number, minute: number): string {
  return `${pad(hour)}:${pad(minute)}`;
}

/** A schedule in words: 「每个工作日 09:00」, "Weekdays at 09:00". */
export function scheduleWords(t: TFunction<"settings">, s: Pick<AutomationSchedule, "kind" | "hour" | "minute" | "weekday"> | undefined): string {
  const kind = s && kindName(s.kind);
  if (!s || !kind) return t("automations.when.none");
  const time = clock(s.hour, s.minute);
  if (kind === "hourly") return t("automations.when.hourly", { minute: pad(s.minute) });
  if (kind === "weekly") return t("automations.when.weekly", { day: t(`automations.days.${s.weekday as Day}`), time });
  return t(`automations.when.${kind}`, { time });
}

/**
 * The model, effort and mode an automation's edit sheet (which does not show them) saves it with: what it had, while
 * its agent is the one it had; none for another agent, whose sessions then run with the machine's defaults for it.
 */
export function agentSettings(was: Pick<Automation, "agent" | "model" | "effort" | "mode"> | undefined, agent: string): Pick<Automation, "model" | "effort" | "mode"> {
  return was && was.agent === agent ? { model: was.model, effort: was.effort, mode: was.mode } : { model: "", effort: "", mode: "" };
}

/** A machine's time zone as it gave it with its automations; undefined when it gave none: not known. */
export type MachineZone = Pick<AutomationZone, "timeZone" | "utcOffsetSeconds"> | undefined;

/**
 * A machine's time zone and its offset now: "Asia/Shanghai (UTC+8)", "UTC+5:30" without a name; undefined when the
 * zone is not known (not "UTC+0").
 */
export function zoneText(z: MachineZone): string | undefined {
  if (!z) return undefined;
  const sign = z.utcOffsetSeconds < 0 ? "-" : "+";
  const abs = Math.abs(z.utcOffsetSeconds);
  const h = Math.floor(abs / 3600);
  const m = Math.floor((abs % 3600) / 60);
  const off = `UTC${sign}${h}${m ? `:${pad(m)}` : ""}`;
  return z.timeZone && z.timeZone !== off ? `${z.timeZone} (${off})` : off;
}

/**
 * When an instant falls on the machine's clock, which its schedule names: its zone when the zone is one this app
 * knows by its IANA name, else the offset the machine gave; "11月30日 09:00", "Nov 30, 09:00". On this computer's
 * clock when the machine's zone is not known.
 */
export function machineTime(d: Date, lang: string, z: MachineZone): string {
  const opts: Intl.DateTimeFormatOptions = { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
  if (!z) return new Intl.DateTimeFormat(lang, opts).format(d);
  const { timeZone: zone, utcOffsetSeconds: offsetSeconds } = z;
  // Only an IANA name ("Asia/Shanghai"): an abbreviation is ambiguous (China's CST is Intl's US Central).
  if (zone.includes("/")) {
    try {
      return new Intl.DateTimeFormat(lang, { ...opts, timeZone: zone }).format(d);
    } catch {
      // A zone this app does not know: as below.
    }
  }
  // The offset the machine has now, read as UTC.
  return new Intl.DateTimeFormat(lang, { ...opts, timeZone: "UTC" }).format(new Date(d.getTime() + offsetSeconds * 1000));
}

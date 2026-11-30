import type { TFunction } from "i18next";
import type { AutomationRun, AutomationSchedule } from "@aide/proto/machine";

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

/** A machine's time zone and its offset now: "Asia/Shanghai (UTC+8)", "UTC+5:30" without a name. */
export function zoneText(zone: string, offsetSeconds: number): string {
  const sign = offsetSeconds < 0 ? "-" : "+";
  const abs = Math.abs(offsetSeconds);
  const h = Math.floor(abs / 3600);
  const m = Math.floor((abs % 3600) / 60);
  const off = `UTC${sign}${h}${m ? `:${pad(m)}` : ""}`;
  return zone && zone !== off ? `${zone} (${off})` : off;
}

/**
 * When an instant falls on the machine's clock, which its schedule names: its zone when the zone is one this app
 * knows by its IANA name, else the offset the machine gave; "11月30日 09:00", "Nov 30, 09:00".
 */
export function machineTime(d: Date, lang: string, zone: string, offsetSeconds: number): string {
  const opts: Intl.DateTimeFormatOptions = { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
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

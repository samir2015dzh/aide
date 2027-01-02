import type { TFunction } from "i18next";

/** How long a turn went, in words: 「1 分 24 秒」. */
export function tookText(t: TFunction<"session">, ms: number): string {
  const s = Math.max(1, Math.round(ms / 1000));
  return s < 60 ? t("foot.seconds", { s }) : s < 3600 ? t("foot.minutes", { m: Math.floor(s / 60), s: s % 60 }) : t("foot.hours", { h: Math.floor(s / 3600), m: Math.floor(s / 60) % 60 });
}

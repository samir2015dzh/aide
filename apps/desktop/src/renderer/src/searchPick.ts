/**
 * What the ⌘K palette finds besides sessions (工单 #291 #49): the bots, rooms and pages whose words hold every word
 * typed, in their own order, at most `max`. Nothing typed, none: the palette lists sessions then.
 */
export function pickNamed<T>(items: readonly T[], query: string, words: (item: T) => string[], max = 8): T[] {
  const q = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (q.length === 0) return [];
  return items.filter((it) => {
    const text = words(it).join(" ").toLowerCase();
    return q.every((w) => text.includes(w));
  }).slice(0, max);
}

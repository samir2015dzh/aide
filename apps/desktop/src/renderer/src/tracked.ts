/** now, or was itself when it holds the same (`same`: what counts as it), so that what shows it is not drawn again. */
export function keepSame<T>(was: T[], now: T[], same: (a: T, b: T) => boolean = Object.is): T[] {
  return was.length === now.length && now.every((x, i) => same(x, was[i])) ? was : now;
}

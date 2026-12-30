/**
 * What a component reads of a large object that is replaced at each change (useStore). Each call gives the object as
 * now() has it, and the same one again until a field read from it changed: read in a render, or later in a handler.
 * Read field by field, never spread.
 */
export function tracked<T extends object>(now: () => T): () => T {
  let last: { from: T; read: Set<keyof T>; view: T } | undefined;
  return () => {
    const cur = now();
    if (last && [...last.read].every((k) => last!.from[k] === cur[k])) {
      last.from = cur;
      return last.view;
    }
    const read = new Set<keyof T>();
    const next = { from: cur, read, view: new Proxy({} as T, { get: (_, k) => (read.add(k as keyof T), next.from[k as keyof T]) }) };
    last = next;
    return next.view;
  };
}

/** now, or was itself when it holds the same (`same`: what counts as it), so that what shows it is not drawn again. */
export function keepSame<T>(was: T[], now: T[], same: (a: T, b: T) => boolean = Object.is): T[] {
  return was.length === now.length && now.every((x, i) => same(x, was[i])) ? was : now;
}

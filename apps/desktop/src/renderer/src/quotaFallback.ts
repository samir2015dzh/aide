// The fallback engines of a quota recovery policy (工单 #291 #67): picked from the coding agents the machine has,
// in the order picked, with any other engine typed by its id.

/** Picked, it goes last in the order; picked again, it leaves it. */
export function toggleFallback(order: readonly string[], id: string): string[] {
  return order.includes(id) ? order.filter((x) => x !== id) : [...order, id];
}

/** A policy's engines: those the machine has (in order), and the rest as typed text ("a, b"). */
export function splitFallback(ids: readonly string[], known: ReadonlySet<string>): { picked: string[]; other: string } {
  return { picked: ids.filter((x) => known.has(x)), other: ids.filter((x) => !known.has(x)).join(", ") };
}

/** What is saved: the picked engines, then the typed ones, each once, never the agent itself. */
export function joinFallback(picked: readonly string[], other: string, self: string): string[] {
  const out: string[] = [];
  for (const id of [...picked, ...other.split(",").map((s) => s.trim())]) if (id && id !== self && !out.includes(id)) out.push(id);
  return out;
}

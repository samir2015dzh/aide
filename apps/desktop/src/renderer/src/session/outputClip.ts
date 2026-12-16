// A tool's whole output as a row shows it (工单 #291 #30): past about 256 KB, its head and its tail, with what was cut
// between them counted, as plain functions so node --test loads this file as the other page logic.

/** Characters kept of an output's start, and of its end: about 256 KB in all. */
export const OUTPUT_HEAD = 128 * 1024;
export const OUTPUT_TAIL = 128 * 1024;

/** An output as kept: its start (all of it while short), its end once it is long, and the characters left out between. */
export type Clipped = { head: string; tail: string; cut: number };

export const emptyClip: Clipped = { head: "", tail: "", cut: 0 };

/** A low surrogate: the second half of a character, which a cut must not leave alone. */
const low = (s: string, i: number) => {
  const c = s.charCodeAt(i);
  return c >= 0xdc00 && c <= 0xdfff;
};

/** c with more of the output after it: what does not fit the head goes to the tail, whose start goes once it is full. */
export function clipAppend(c: Clipped, more: string, head = OUTPUT_HEAD, tail = OUTPUT_TAIL): Clipped {
  if (more === "") return c;
  let h = c.head;
  let rest = more;
  if (c.tail === "" && c.cut === 0 && h.length < head) {
    let room = head - h.length;
    if (room < rest.length && low(rest, room)) room--; // a character is not split
    h += rest.slice(0, room);
    rest = rest.slice(room);
    if (rest === "") return { head: h, tail: "", cut: 0 };
  }
  let t = c.tail + rest;
  let cut = c.cut;
  if (t.length > tail) {
    let drop = t.length - tail;
    if (low(t, drop)) drop++;
    cut += drop;
    t = t.slice(drop);
  }
  return { head: h, tail: t, cut };
}

/** The text a row shows: all of it, or its head and tail with `note` (what was cut) on a line between them. */
export function clippedText(c: Clipped, note: (cut: number) => string): string {
  if (c.cut === 0) return c.head + c.tail;
  return `${c.head}\n${note(c.cut)}\n${c.tail}`;
}

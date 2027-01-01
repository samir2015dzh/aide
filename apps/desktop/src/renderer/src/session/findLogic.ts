// Finding words in the open conversation (⌘F): in its rows' data, so that rows not drawn count too. Plain functions:
// node --test loads this file. The page marks the same words in the rows it draws (findMarks.ts).
// After Alma's find in a thread (MIT).

const quotes: [RegExp, string][] = [[/[‘’‚‛′]/g, "'"], [/[“”„‟″]/g, '"']];
/** text as find compares it: lower case, and a curly quote as the straight one typed for it. One for one, so places stay put. */
export function folded(text: string): string {
  let low = text.toLowerCase();
  if (low.length !== text.length) low = [...text].map((c) => (c.toLowerCase().length === c.length ? c.toLowerCase() : c)).join("");
  return quotes.reduce((t, [curly, straight]) => t.replace(curly, straight), low);
}

/** Where q is in text (both folded), one after the other: each place's start. */
export function places(text: string, q: string): number[] {
  const out: number[] = [];
  if (q === "") return out;
  for (let i = text.indexOf(q); i >= 0; i = text.indexOf(q, i + q.length)) out.push(i);
  return out;
}

/**
 * Whether a Markdown text may say q (folded) once read: what is surely without it is not read, which takes long for a
 * long conversation. Words marked up inside (**wo**rd) still count.
 */
export function maySay(markdown: string, q: string): boolean {
  const words = q.match(/[\p{L}\p{N}]+/gu);
  if (!words) return true;
  const t = folded(markdown);
  const bare = (x: string) => x.replace(/[^\p{L}\p{N}]+/gu, "");
  return words.every((w) => t.includes(w)) || bare(t).includes(bare(q));
}

/** One place the words are at: the row, and which of the row's places. */
export type Hit = { key: string; row: number; nth: number };

/** Every place q (folded) is at in the rows' texts (folded), in the conversation's order. */
export function findHits(rows: readonly { key: string }[], q: string, textsOf: (i: number) => readonly string[]): Hit[] {
  const out: Hit[] = [];
  if (q === "") return out;
  rows.forEach(({ key }, row) => {
    let nth = 0;
    for (const text of textsOf(row)) for (const _ of places(text, q)) out.push({ key, row, nth: nth++ });
  });
  return out;
}

/** Where a hit is in the list now (rows come in above it, and it grows); -1 when it is not there. */
export const hitAt = (hits: readonly Hit[], h: Hit | undefined): number => (h ? hits.findIndex((x) => x.key === h.key && x.nth === h.nth) : -1);

/**
 * The hit new words start at: the first from the row at the top of the view (or the hit before), as a browser's find
 * does; at the conversation's end, which is read from there, the latest. -1 when there is none.
 */
export function startAt(hits: readonly Hit[], from: { row: number; end: boolean }): number {
  if (hits.length === 0) return -1;
  const i = from.end ? -1 : hits.findIndex((h) => h.row >= from.row);
  return i >= 0 ? i : hits.length - 1;
}

/** The next hit (1) or the one before (-1), round the ends; from none (-1), the first or the last. */
export const stepHit = (at: number, d: 1 | -1, n: number): number => (n === 0 ? -1 : at < 0 && d < 0 ? n - 1 : (at + d + n) % n);

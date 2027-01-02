import { folded, places } from "./findLogic";

// The words found, in the rows the page draws: as ranges for the CSS Custom Highlight API, which changes nothing of
// the rows (they come and go as the conversation scrolls, useVirtualRows).

/** What a row shows besides its words: its buttons and labels, formulas (drawn twice) and diagrams. */
const NOT_WORDS = "button, .cb-h, .md-table-more, .md-details > summary, [aria-hidden=true], .katex, svg, [data-footnote-ref], [data-footnote-backref]";
const BLOCKS = "p, h1, h2, h3, h4, h5, h6, li, td, th, pre, blockquote, .sel-text";

/** Where q (folded) is in a row as drawn, in order: in each block of its words apart, as its data is read (markdown/plain.ts). */
export function rangesIn(row: Element, q: string): Range[] {
  const out: Range[] = [];
  for (const root of row.querySelectorAll(".sel-text")) {
    if (root.parentElement?.closest(".sel-text")) continue;
    let block: Element | null = null;
    let text = "";
    let nodes: { node: Text; at: number }[] = [];
    const flush = () => {
      const at = (i: number) => nodes.findLast((n) => n.at <= i)!;
      for (const i of places(folded(text), q)) {
        const [a, b] = [at(i), at(i + q.length - 1)];
        const r = document.createRange();
        r.setStart(a.node, i - a.at);
        r.setEnd(b.node, i + q.length - b.at);
        out.push(r);
      }
      text = "";
      nodes = [];
    };
    const walk = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, (n) =>
      n instanceof Element ? (n.matches(NOT_WORDS) ? NodeFilter.FILTER_REJECT : n.tagName === "BR" ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP) : NodeFilter.FILTER_ACCEPT,
    );
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      if (!(n instanceof Text)) {
        text += "\n";
        continue;
      }
      const at = n.parentElement!.closest(BLOCKS);
      if (at !== block) flush();
      block = at;
      nodes.push({ node: n, at: text.length });
      text += n.data;
    }
    flush();
  }
  return out;
}

/** Marks the places, the one gone to more strongly; none takes the marks away. */
export function mark(all: Range[], now: Range | undefined) {
  if (all.length === 0) {
    CSS.highlights.delete("found");
    CSS.highlights.delete("found-now");
    return;
  }
  CSS.highlights.set("found", new Highlight(...all));
  const strong = new Highlight(...(now ? [now] : []));
  strong.priority = 1;
  CSS.highlights.set("found-now", strong);
}

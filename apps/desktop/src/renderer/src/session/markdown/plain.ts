import type { Root, RootContent } from "mdast";
import remarkDirective from "remark-directive";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import remarkParse from "remark-parse";
import { unified } from "unified";
import { contentExtensions } from "./plugins.ts";
import { texMath } from "./tex.ts";

// A reply's Markdown as it reads, for finding words in rows that are not drawn: the same grammar as the renderer
// (Markdown.tsx), without its marks.

const reader = unified().use(remarkParse).use(remarkGfm, { singleTilde: false }).use(remarkMath, { singleDollarTextMath: false }).use(remarkDirective).use(texMath).use(contentExtensions);

type Node = Root | RootContent;
/** What holds words of its own: each is read apart, as the page draws each apart. */
const BLOCKS = new Set(["paragraph", "heading", "tableCell"]);

/** The words the renderer shows of it, each paragraph, heading, cell and code block apart; formulas, diagrams and pictures have none. */
export function shownWords(markdown: string): string[] {
  const out: string[] = [];
  const words = (n: Node): string =>
    n.type === "text" || n.type === "inlineCode" || n.type === "html" ? n.value : n.type === "break" ? "\n" : "children" in n ? (n.children as Node[]).map(words).join("") : "";
  const walk = (n: Node) => {
    if (n.type === "code") {
      if (n.lang?.toLowerCase() !== "mermaid" && n.lang !== "math") out.push(n.value);
    } else if (BLOCKS.has(n.type) || n.type === "html") out.push(words(n));
    else if ("children" in n) for (const c of n.children as Node[]) walk(c);
  };
  walk(reader.runSync(reader.parse(markdown), { value: markdown } as never) as Root);
  return out.filter((x) => x !== "");
}

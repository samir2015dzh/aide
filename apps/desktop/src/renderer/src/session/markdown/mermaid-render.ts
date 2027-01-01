import mermaid from "mermaid";
import { MAX_DIAGRAM_LENGTH, prepareDiagram, validDiagram } from "./diagram-source";
import { diagramColors, readToken } from "./diagram-theme";

const cache = new Map<string, string>();
let queue: Promise<unknown> = Promise.resolve();
let serial = 0;

export function renderDiagram(source: string, dark: boolean): Promise<string> {
  if (!validDiagram(source)) return Promise.reject(new Error("unsupported diagram"));
  const key = `${dark}:${source}`;
  const found = cache.get(key);
  if (found) return Promise.resolve(found);
  const result = queue.then(async () => {
    mermaid.initialize({
      startOnLoad: false, securityLevel: "strict", suppressErrorRendering: true,
      theme: "base", maxTextSize: MAX_DIAGRAM_LENGTH, maxEdges: 400,
      htmlLabels: false, fontFamily: 'system-ui, "PingFang SC", sans-serif',
      // The design tokens' colours, one set for light and one for dark (#291)
      themeVariables: { ...diagramColors(dark, readToken), fontSize: "14px" },
      flowchart: { htmlLabels: false, useMaxWidth: false, padding: 16 },
      sequence: { useMaxWidth: false },
    });
    const { svg } = await mermaid.render(`aide-diagram-${++serial}`, prepareDiagram(source));
    cache.set(key, svg);
    while (cache.size > 30) cache.delete(cache.keys().next().value!);
    return svg;
  });
  queue = result.catch(() => {});
  return result;
}

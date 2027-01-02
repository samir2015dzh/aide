// Quoting a reply in the message box: a Markdown quote in the draft, nothing else. Plain functions: node --test loads this file.

/** The draft with the selected text quoted under it, and a line to write on. */
export function withQuote(draft: string, selected: string): string {
  const lines = selected.replace(/\r\n?/g, "\n").trim().replace(/\n\s*\n/g, "\n\n").split("\n");
  const quote = lines.map((l) => `> ${l}`.trimEnd()).join("\n");
  const before = draft.trimEnd();
  return `${before === "" ? "" : `${before}\n\n`}${quote}\n\n`;
}

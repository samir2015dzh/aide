// Whom the owner names in a room's box, by its words.

type Member = { botKey: string; name: string };

/** The members the words name: "@" and a member's name, the longest that fits ("@Codex 2" is not also "@Codex"). */
export function namedIn(text: string, members: readonly Member[]): string[] {
  let l = text.toLowerCase();
  const hit = new Set<string>();
  for (const m of [...members].sort((a, b) => b.name.length - a.name.length)) {
    const name = `@${m.name.toLowerCase()}`;
    if (m.name === "" || !l.includes(name)) continue;
    hit.add(m.botKey);
    l = l.replaceAll(name, "\n");
  }
  return members.filter((m) => hit.has(m.botKey)).map((m) => m.botKey);
}

/** What is typed so far after the "@" the words end with; undefined when they end with none (an address is none). */
export function atQuery(text: string): string | undefined {
  return /(?:^|[^\w.%+-])@([^@\n]*)$/.exec(text)?.[1];
}

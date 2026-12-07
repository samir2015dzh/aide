// What a turn's reply hands over (工单 #248, after hermesh #144's deliverable pills): the files and web pages its
// words link to as Markdown links, each once, to show as tags under the reply rather than only inside its prose.
// Only an explicit link counts: a path or address merely written in the text, in inline code or in a code block, is
// talk, not a deliverable. Pictures are left out (the reply draws them where they are, 工单 #158), as are source
// files and a line cited in one (`a.ts#L12`): those are what the work touched, which the changes panel shows.

/** link: a web page; file: a file the agent made, by the path it wrote. */
export type Deliverable = { kind: "link" | "file"; target: string; label: string };

/** What kind of file a deliverable is, by its name: what its tag's icon says. */
export type DeliverableFile = "page" | "doc" | "pdf" | "office" | "media" | "package";

const fileKinds: Record<string, DeliverableFile> = {
  html: "page", htm: "page",
  md: "doc", markdown: "doc", txt: "doc", rtf: "doc",
  pdf: "pdf",
  doc: "office", docx: "office", xls: "office", xlsx: "office", ppt: "office", pptx: "office", odt: "office", ods: "office", odp: "office",
  key: "office", numbers: "office", pages: "office", csv: "office",
  mp3: "media", wav: "media", m4a: "media", mp4: "media", mov: "media", webm: "media",
  zip: "package", tgz: "package", gz: "package", dmg: "package", pkg: "package", apk: "package", aab: "package", ipa: "package",
  exe: "package", msi: "package", deb: "package", rpm: "package",
};

/** Markdown files that are a repository's own conventions, not something made for the person (hermesh #144's list). */
const repoMeta = /^(?:agents|claude|gemini|skill|changelog|contributing|code_of_conduct|security|license|copying|readme(?:\.[\w-]+)?)\.(?:md|markdown)$/i;

const fence = /^ {0,3}(`{3,}|~{3,})(.*)$/;

/** The text without its fenced code blocks: what is in one is code, not the reply's words. */
function withoutFences(text: string): string {
  const kept: string[] = [];
  let open = "";
  for (const line of text.split("\n")) {
    const m = fence.exec(line);
    if (open === "") {
      if (m && !(m[1][0] === "`" && m[2].includes("`"))) open = m[1];
      else kept.push(line);
    } else if (m && m[1][0] === open[0] && m[1].length >= open.length && m[2].trim() === "") open = "";
  }
  return kept.join("\n");
}

/** A file name's last part, as the tag shows it. */
export function baseName(path: string): string {
  return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
}

/** The kind of a deliverable file, or undefined for one that is not (source, a picture, a repository's own notes). */
export function deliverableFile(path: string): DeliverableFile | undefined {
  const name = baseName(path);
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return undefined;
  const kind = fileKinds[name.slice(dot + 1).toLowerCase()];
  return kind === "doc" && repoMeta.test(name) ? undefined : kind;
}

// [label](target "title"): the label without brackets in it but escaped ones; the target bare or in <>.
const mdLink = /(!?)\[((?:\\.|[^\]\\\n])*)\]\(\s*(<[^>\n]*>|[^\s)]+)(?:\s+(?:"[^"\n]*"|'[^'\n]*'))?\s*\)/g;

/** A link's target as a file path: file:// read as its path, a web or other address none. */
function filePath(target: string): string | undefined {
  if (/^file:\/\//i.test(target)) {
    try {
      return decodeURIComponent(new URL(target).pathname).replace(/^\/([A-Za-z]:\/)/, "$1");
    } catch {
      return undefined;
    }
  }
  if (/^[a-z][\w+.-]*:/i.test(target) && !/^[A-Za-z]:[\\/]/.test(target)) return undefined;
  try {
    return decodeURI(target);
  } catch {
    return target;
  }
}

/** The deliverables a reply's words link to, in the order first linked, each once. */
export function replyDeliverables(text: string): Deliverable[] {
  const out: Deliverable[] = [];
  const seen = new Set<string>();
  const words = withoutFences(text).replace(/`[^`\n]*`/g, "");
  for (const m of words.matchAll(mdLink)) {
    if (m[1] === "!") continue;
    const target = m[3].replace(/^<|>$/g, "");
    const label = m[2].replace(/\\(.)/g, "$1").replace(/[*_`]/g, "").trim();
    let it: Deliverable | undefined;
    if (/^https?:\/\//i.test(target)) {
      let host = target;
      try {
        host = new URL(target).host;
      } catch {
        continue;
      }
      it = { kind: "link", target, label: label || host };
    } else {
      const path = filePath(target);
      // A line cited (a.ts#L12, a.ts:12) or a place in the reply (#heading) is no file handed over.
      if (!path || path.startsWith("#") || /#L?\d+|:\d+(?::\d+)?$/.test(path) || !deliverableFile(path)) continue;
      it = { kind: "file", target: path.replace(/#.*$/, ""), label: baseName(path) };
    }
    if (seen.has(it.target)) continue;
    seen.add(it.target);
    out.push(it);
  }
  return out;
}

import { t } from "./i18n";

// What goes with a message (工单 #91): images, audio and any other file. The machine takes at most 20 files and 32 MiB
// per message, saves each beside the session and lists its path in the message; PNG, JPEG, GIF and WebP images up to
// 3.5 MiB are also shown to the agent as images (aide-machine/src/message.rs). What does not fit is said, by kind and
// name, before anything is sent: never dropped unsaid.

export const maxAttachments = 20;
export const maxAttachmentBytes = 32 << 20;
export const maxInlineImage = 3584 << 10;
const inlineImages = ["image/png", "image/jpeg", "image/gif", "image/webp"];

export type AttachmentKind = "image" | "audio" | "file";

/** A file about to go with a message. */
export type PendingFile = { name: string; type: string; size: number };

const audioExt = /\.(mp3|wav|m4a|aac|ogg|oga|opus|flac|amr|wma|aiff?|caf|3gp)$/i;
const imageExt = /\.(png|jpe?g|gif|webp|heic|heif|bmp|tiff?|svg|avif)$/i;

export function attachmentKind(f: Pick<PendingFile, "name" | "type">): AttachmentKind {
  if (f.type.startsWith("image/") || (f.type === "" && imageExt.test(f.name))) return "image";
  if (f.type.startsWith("audio/") || (f.type === "" && audioExt.test(f.name))) return "audio";
  return "file";
}

/** Whether the agent is shown it as an image (an agent that takes images): else it gets the file. */
export function shownAsImage(f: Pick<PendingFile, "type" | "size">): boolean {
  return inlineImages.includes(f.type) && f.size <= maxInlineImage;
}

/** A size as people read it: 820 B, 12 KB, 3.4 MB. */
export function sizeText(n: number): string {
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(1).replace(/\.0$/, "")} MB`;
  if (n >= 1 << 10) return `${Math.round(n / (1 << 10))} KB`;
  return `${n} B`;
}

/**
 * How the agent gets it, when that is not what the owner might think (an image it is not shown as one). images: whether
 * the agent takes images (AgentCapabilities.images; unknown counts as yes): one that does not gets each as a file, said
 * before it is sent (工单 #240).
 */
export function attachmentNote(f: PendingFile, images = true): string {
  if (attachmentKind(f) !== "image" || (images && shownAsImage(f))) return "";
  if (!images) return t("attach.agentNoImages");
  return t(inlineImages.includes(f.type) ? "attach.imageTooBig" : "attach.imageFormat");
}

/** The notes of the files about to go, each once: shown under the box before sending (工单 #240). */
export function attachmentNotes(files: readonly PendingFile[], images = true): string[] {
  return [...new Set(files.map((f) => attachmentNote(f, images)).filter((n) => n !== ""))];
}

/** Which of the new files fit with those already there; why each other does not, in words naming its kind. */
export function admitAttachments<T extends PendingFile>(have: readonly T[], add: readonly T[]): { take: T[]; refused: string[] } {
  const take: T[] = [];
  const refused: string[] = [];
  let count = have.length;
  let bytes = have.reduce((n, f) => n + f.size, 0);
  for (const f of add) {
    const kind = t(`attach.kind.${attachmentKind(f)}`);
    if (count >= maxAttachments) refused.push(t("attach.tooMany", { kind, name: f.name, max: maxAttachments }));
    else if (bytes + f.size > maxAttachmentBytes) refused.push(t("attach.tooBig", { kind, name: f.name, max: sizeText(maxAttachmentBytes) }));
    else {
      take.push(f);
      count++;
      bytes += f.size;
    }
  }
  return { take, refused };
}

/**
 * Whether a paste attaches its files (工单 #143, after upstream fb7b9fc0): a screenshot, a picture copied or files
 * copied in the file manager do. One with words does not when none of its files is a file on this computer: an app
 * that copies words (a spreadsheet's cells, a slide's text) adds a picture of them, and the owner meant the words.
 */
export function pasteAttaches(text: string, files: number, paths: readonly string[]): boolean {
  if (files === 0) return false;
  return text.trim() === "" || paths.some((p) => p !== "");
}

/**
 * The new files that are not already there (工单 #143): the same file picked, pasted or dropped twice goes once. The
 * same is its name, type and size (a paste gives the same picture a new time each time).
 */
export function freshFiles<T extends PendingFile>(have: readonly T[], add: readonly T[]): T[] {
  const key = (f: T) => `${f.name}\n${f.type}\n${f.size}`;
  const seen = new Set(have.map(key));
  return add.filter((f) => !seen.has(key(f)) && (seen.add(key(f)), true));
}

/**
 * A long paste goes as a text file (工单 #182, after upstream 96adf583): words of more than 5000 characters pasted at
 * once into a box that takes files become pasted-text.txt, so the message stays short to read; up to 20000 they can be
 * put back as words. A box that does not take files keeps every paste as words.
 */
export const pasteFileOver = 5000;
export const pasteTextMax = 20000;
export const pastedName = "pasted-text.txt";
export const pastedType = "text/plain";

/** Whether words pasted at once go as a file. */
export function longPaste(text: string): boolean {
  return text.length > pasteFileOver;
}

/** Whether a pasted file can still be put back as words (not too long for the box). */
export function pastedAsText(text: string): boolean {
  return text.length <= pasteTextMax;
}

/** The box's words with the pasted words put back at their end, on a line of their own. */
export function withPasted(value: string, text: string): string {
  return value === "" || value.endsWith("\n") ? value + text : `${value}\n${text}`;
}

/**
 * The name for words pasted as a file: pasted-text.txt, then pasted-text-2.txt and on for other words; null when the
 * same words are already there (pasted twice, they go once).
 */
export function pastedFileName(have: readonly { name: string; pasted?: string }[], text: string): string | null {
  if (have.some((f) => f.pasted === text)) return null;
  const names = new Set(have.map((f) => f.name));
  for (let n = 1; ; n++) {
    const name = n === 1 ? pastedName : pastedName.replace(/\.txt$/, `-${n}.txt`);
    if (!names.has(name)) return name;
  }
}

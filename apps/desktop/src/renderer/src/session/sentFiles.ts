import { useEffect, useState, useSyncExternalStore } from "react";
import { local } from "../api";
import { oldestFree, pictureGone } from "./pictures";

// Pictures of a session, as their thumbnails (工单 #143, #156, #158): found by their SHA-256 (the machine keeps the
// file, and its name may change; its content does not). One this window sent is here at once; any other (sent from
// another device, sent before a restart, or shown by one of the agent's replies) the machine gives back
// (ReadAttachment) when it is first drawn, and it stays for as long as the window is open.

/** thumb: a smaller copy to draw it small with, where it is large (工单 #291 #29); url, the picture itself. */
export type Picture = { url: string; name: string; size: number; sha256: string; thumb?: string; bytes?: number };

const kept = new Map<string, Picture>();
// At most this many, and this many bytes in all, the oldest going first (工单 #291 #29: a few large ones are as heavy as many).
const most = 80;
const mostBytes = 96 * 1024 * 1024;
let generation = 0;
// The pictures drawn now, by address, and how many times (工单 #297 #17): none of them goes to make room.
const drawn = new Map<string, number>();

/** Holds a picture while it is drawn; the call it gives lets go of it. */
function holdDrawn(url: string): () => void {
  drawn.set(url, (drawn.get(url) ?? 0) + 1);
  return () => {
    const n = (drawn.get(url) ?? 1) - 1;
    if (n > 0) drawn.set(url, n);
    else drawn.delete(url);
  };
}

/** Whether a picture's address is still kept (not let go to make room, nor on signing out). */
function stillKept(url: string): boolean {
  for (const p of kept.values()) if (p.url === url) return true;
  return false;
}

async function sha256(data: Uint8Array): Promise<string> {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", data as Uint8Array<ArrayBuffer>));
  return Array.from(d, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** The bytes the pictures kept hold, each once (one may be kept by its SHA-256 and by its path). */
function keptBytes(): number {
  const seen = new Map<string, number>();
  for (const p of kept.values()) seen.set(p.url, p.bytes ?? p.size);
  let n = 0;
  for (const b of seen.values()) n += b;
  return n;
}

function forget(p: Picture) {
  if ([...kept.values()].some((x) => x.url === p.url)) return;
  URL.revokeObjectURL(p.url);
  if (p.thumb) URL.revokeObjectURL(p.thumb);
}

function keep(key: string, p: Picture) {
  kept.set(key, p);
  // The one just kept stays, however large; so does every one drawn now (工单 #297 #17).
  while (kept.size > 1 && (kept.size > most || keptBytes() > mostBytes)) {
    const old = oldestFree(kept, (url) => url === p.url || drawn.has(url));
    if (old === undefined) break;
    const q = kept.get(old)!;
    kept.delete(old);
    forget(q);
  }
}

/** Forgets cached picture thumbnails and revokes their object URLs (signing out, another account). */
export function clearSentFiles() {
  generation++;
  const urls = new Set<string>();
  for (const p of kept.values()) {
    urls.add(p.url);
    if (p.thumb) urls.add(p.thumb);
  }
  kept.clear();
  asked.clear();
  gone.clear();
  for (const u of urls) URL.revokeObjectURL(u);
}

/**
 * Larger than this, a picture is drawn small from a copy of this width: twice the widest it shows (a reply's, 460), for
 * sharp screens. Still far less to decode than a photo or a large screenshot.
 */
const thumbFrom = 512 * 1024;
const thumbWidth = 920;
/** Nor taller than this: a very long screenshot's copy stays wide enough to read at its top. */
const thumbHeight = 4000;

/**
 * A picture as kept: the picture, and where it is large a smaller copy to draw it small with, so that a thumbnail does
 * not decode the whole picture (工单 #291 #29). An animation or a drawing keeps itself; a copy that can't be made, too.
 */
async function pictureOf(data: Uint8Array, mediaType: string, name: string, sha: string, size: number): Promise<Picture> {
  const blob = new Blob([data as Uint8Array<ArrayBuffer>], { type: mediaType });
  const pic: Picture = { url: URL.createObjectURL(blob), name, size, sha256: sha, bytes: blob.size };
  if (blob.size < thumbFrom || mediaType === "image/gif" || mediaType === "image/svg+xml" || typeof createImageBitmap !== "function" || typeof OffscreenCanvas === "undefined") return pic;
  try {
    // Decoded once here, then let go: what stays decoded while it shows is the copy.
    const whole = await createImageBitmap(blob);
    const scale = Math.min(thumbWidth / whole.width, thumbHeight / whole.height, 1);
    if (scale > 0.75) {
      whole.close();
      return pic;
    }
    const w = Math.max(1, Math.round(whole.width * scale));
    const h = Math.max(1, Math.round(whole.height * scale));
    const canvas = new OffscreenCanvas(w, h);
    canvas.getContext("2d")?.drawImage(whole, 0, 0, w, h);
    whole.close();
    const small = await canvas.convertToBlob({ type: "image/webp", quality: 0.85 });
    if (small.size < blob.size) return { ...pic, thumb: URL.createObjectURL(small), bytes: blob.size + small.size };
  } catch {
    // Drawn from the picture itself.
  }
  return pic;
}

/** Keeps the pictures of a message about to be sent. */
export async function rememberSent(files: { name?: string; mediaType: string; data: Uint8Array }[]): Promise<void> {
  const g = generation;
  for (const f of files) {
    if (!f.mediaType.startsWith("image/")) continue;
    const sum = await sha256(f.data);
    if (g !== generation || kept.has(sum)) continue;
    const pic = await pictureOf(f.data, f.mediaType, f.name ?? "", sum, f.data.length);
    if (g !== generation || kept.has(sum)) {
      URL.revokeObjectURL(pic.url);
      if (pic.thumb) URL.revokeObjectURL(pic.thumb);
      continue;
    }
    keep(sum, pic);
  }
}

/** The thumbnail of a picture this window sent, or "". */
export function sentPicture(sha: string): string {
  return kept.get(sha)?.url ?? "";
}

/**
 * What a picture's read came to (工单 #291 #22): the picture; "gone", the machine keeps no such file (for good, so
 * not asked again); "unreadable", it could not be asked now (offline, a timeout): asked again on retryPictures.
 */
export type PictureState = Picture | "loading" | "gone" | "unreadable";

const gone = new Set<string>();

// Each retryPictures asks again for every picture that could not be read (工单 #291 #22).
let round = 0;
const rounds = new Set<() => void>();
export function retryPictures() {
  round++;
  for (const fn of rounds) fn();
}
const onRound = (fn: () => void) => (rounds.add(fn), () => void rounds.delete(fn));
const roundNow = () => round;
// Connectivity back: the ones that could not be read are asked for again.
if (typeof window !== "undefined") window.addEventListener("online", retryPictures);

// At most this many pictures are asked for at once, so that large ones never hold up a session's events on a slow link.
const atOnce = 3;
let asking = 0;
const queue: (() => void)[] = [];
const asked = new Map<string, Promise<Picture | "gone" | "unreadable">>();

async function slot<T>(f: () => Promise<T>): Promise<T> {
  while (asking >= atOnce) await new Promise<void>((go) => queue.push(go));
  asking++;
  try {
    return await f();
  } finally {
    asking--;
    queue.shift()?.();
  }
}

/**
 * A picture of the session by its SHA-256 or, for one a reply showed that no turn kept yet, by its path; "gone" when
 * the machine has none (or can't say, being too old), "unreadable" when it could not be asked now (工单 #291 #22).
 */
function fetchPicture(sessionId: string, sha: string, path: string): Promise<Picture | "gone" | "unreadable"> {
  const key = sha || `${sessionId}\0${path}`;
  const have = kept.get(key);
  if (have) return Promise.resolve(have);
  if (gone.has(key)) return Promise.resolve("gone");
  let p = asked.get(key);
  if (!p) {
    const g = generation;
    p = slot(() => local.readAttachment({ sessionId, sha256: sha, path }))
      .then(async (res): Promise<Picture | "gone"> => {
        if (g !== generation) return "gone";
        const pic = await pictureOf(res.data, res.mediaType, res.name, res.sha256, Number(res.size));
        if (g !== generation) {
          URL.revokeObjectURL(pic.url);
          if (pic.thumb) URL.revokeObjectURL(pic.thumb);
          return "gone";
        }
        keep(key, pic);
        if (!sha && res.sha256) keep(res.sha256, pic);
        return pic;
      })
      .catch((err): "gone" | "unreadable" => {
        if (g !== generation || !pictureGone(err)) return "unreadable"; // offline or a moment's error: not for good
        gone.add(key);
        return "gone";
      })
      .finally(() => {
        if (asked.get(key) === p) asked.delete(key);
      });
    asked.set(key, p);
  }
  return p;
}

/**
 * A picture to draw: "loading" until it comes, "gone" when the machine no longer keeps it (or it isn't asked for:
 * off), "unreadable" when it could not be asked now: asked again on retryPictures (工单 #291 #22).
 */
export function usePicture(sessionId: string, sha: string, path: string, off = false): PictureState {
  const key = sha || `${sessionId}\0${path}`;
  const now = useSyncExternalStore(onRound, roundNow);
  const [got, setGot] = useState<{ key: string; pic: Picture | "gone" | "unreadable"; round: number } | undefined>(() =>
    kept.has(key) ? { key, pic: kept.get(key)!, round } : undefined,
  );
  // One let go meanwhile (signing out, or made room for before it was drawn) is read again (工单 #297 #17).
  const stale = got?.key !== key || (got.pic === "unreadable" && got.round !== now) || (typeof got.pic === "object" && !stillKept(got.pic.url));
  useEffect(() => {
    if (off || !sessionId || (!sha && !path) || !stale) return;
    let live = true;
    void fetchPicture(sessionId, sha, path).then((pic) => live && setGot({ key, pic, round: now }));
    return () => {
      live = false;
    };
  }, [key, off, sessionId, sha, path, stale, now]);
  const shown: PictureState = off ? "gone" : stale || !got ? (kept.get(key) ?? (gone.has(key) ? "gone" : "loading")) : got.pic;
  // Held while drawn: it does not go to make room for others (工单 #297 #17).
  const url = typeof shown === "object" ? shown.url : "";
  useEffect(() => (url ? holdDrawn(url) : undefined), [url]);
  return shown;
}

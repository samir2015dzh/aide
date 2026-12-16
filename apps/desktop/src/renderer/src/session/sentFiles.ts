import { useEffect, useState, useSyncExternalStore } from "react";
import { local } from "../api";
import { pictureGone } from "./pictures";

// Pictures of a session, as their thumbnails (工单 #143, #156, #158): found by their SHA-256 (the machine keeps the
// file, and its name may change; its content does not). One this window sent is here at once; any other (sent from
// another device, sent before a restart, or shown by one of the agent's replies) the machine gives back
// (ReadAttachment) when it is first drawn, and it stays for as long as the window is open.

export type Picture = { url: string; name: string; size: number; sha256: string };

const kept = new Map<string, Picture>();
const most = 80;
let generation = 0;

async function sha256(data: Uint8Array): Promise<string> {
  const d = new Uint8Array(await crypto.subtle.digest("SHA-256", data as Uint8Array<ArrayBuffer>));
  return Array.from(d, (b) => b.toString(16).padStart(2, "0")).join("");
}

function keep(key: string, p: Picture) {
  kept.set(key, p);
  while (kept.size > most) {
    const [old, q] = kept.entries().next().value!;
    kept.delete(old);
    if (![...kept.values()].some((x) => x.url === q.url)) URL.revokeObjectURL(q.url);
  }
}

/** Forgets cached picture thumbnails and revokes their object URLs (signing out, another account). */
export function clearSentFiles() {
  generation++;
  const urls = new Set<string>();
  for (const p of kept.values()) urls.add(p.url);
  kept.clear();
  asked.clear();
  gone.clear();
  for (const u of urls) URL.revokeObjectURL(u);
}

/** Keeps the pictures of a message about to be sent. */
export async function rememberSent(files: { name?: string; mediaType: string; data: Uint8Array }[]): Promise<void> {
  const g = generation;
  for (const f of files) {
    if (!f.mediaType.startsWith("image/")) continue;
    const sum = await sha256(f.data);
    if (g !== generation || kept.has(sum)) continue;
    keep(sum, { url: URL.createObjectURL(new Blob([f.data as Uint8Array<ArrayBuffer>], { type: f.mediaType })), name: f.name ?? "", size: f.data.length, sha256: sum });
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
      .then((res): Picture | "gone" => {
        if (g !== generation) return "gone";
        const pic = { url: URL.createObjectURL(new Blob([res.data as Uint8Array<ArrayBuffer>], { type: res.mediaType })), name: res.name, size: Number(res.size), sha256: res.sha256 };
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
  const stale = got?.key !== key || (got.pic === "unreadable" && got.round !== now);
  useEffect(() => {
    if (off || !sessionId || (!sha && !path) || !stale) return;
    let live = true;
    void fetchPicture(sessionId, sha, path).then((pic) => live && setGot({ key, pic, round: now }));
    return () => {
      live = false;
    };
  }, [key, off, sessionId, sha, path, stale, now]);
  if (off) return "gone";
  if (stale || !got) return kept.get(key) ?? (gone.has(key) ? "gone" : "loading");
  return got.pic;
}

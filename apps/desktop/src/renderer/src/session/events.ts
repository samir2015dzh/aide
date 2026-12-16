import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { fromJsonString, toJsonString } from "@bufbuild/protobuf";
import { EventView, SessionEventSchema, type SessionEvent } from "@aide/proto/session";
import { mergeSessionEvents } from "@aide/core";
import { local } from "../api";
import { keptRecord, readKeptRecord, resumeAfter } from "./keep";
import { followAgainIn } from "./retry";

/**
 * A session's stored events, whether the agent is writing a reply (drafting), and that reply (live, read with
 * useLiveDraft: it grows every few dozen ms, and only what shows it draws again, not the page, 工单 #291 #26);
 * failed: why its events could not be read (工单 #291 #21), until some are, with a way to try again now (it tries
 * again by itself meanwhile).
 */
export type Conversation = { events: SessionEvent[]; drafting: boolean; live: LiveDraft; failed?: ReadFailure };

/** The reply the agent is still writing ("" when none), apart from the events (工单 #291 #26). */
export type LiveDraft = { readonly get: () => string; readonly subscribe: (on: () => void) => () => void };

/** The reply being written, as it grows; whatever reads it draws again with it, and nothing else does. */
export function useLiveDraft(d: LiveDraft): string {
  return useSyncExternalStore(d.subscribe, d.get);
}

/**
 * Where one page's reply being written is kept. Emptied, it tells no one: that comes with the events (the stored
 * reply takes the draft's row in the same render), so the row never shows empty for a frame.
 */
function draftCell() {
  let id = "";
  let text = "";
  const on = new Set<() => void>();
  return {
    set(forId: string, next: string) {
      if (id === forId && text === next) return;
      id = forId;
      text = next;
      if (next !== "") for (const f of on) f();
    },
    feed(forId: string): LiveDraft {
      return {
        get: () => (id === forId ? text : ""),
        subscribe: (f) => {
          on.add(f);
          return () => void on.delete(f);
        },
      };
    },
  };
}

/** The events could not be read: the error, and whether a try asked for is under way. */
export type ReadFailure = { error: unknown; retrying: boolean; retry: () => void };

/**
 * The conversations opened last, the newest last: going back to one shows
 * it at once (also while its machine cannot be reached), and its stream
 * picks up after what it holds. Also persisted to localStorage (工单 #115)
 * so restarting the app shows them at once: a conversation kept whole
 * resumes after its last event; one kept only in part (its last
 * persistMaxEvents) is read again from its start, so that no earlier turn
 * goes missing.
 */
export type Held = { events: SessionEvent[]; whole: boolean };
const kept = new Map<string, Held>();
const keepAtMost = 10;
const persistPrefix = "aide.sessionEvents.v1:";
const persistIndexKey = "aide.sessionEvents.v1:index";
const persistMaxEvents = 250;

function loadPersisted(id: string): Held {
  try {
    if (typeof localStorage === "undefined") return { events: [], whole: false };
    const rec = readKeptRecord(localStorage.getItem(persistPrefix + id));
    const events = rec.events.map((s) => fromJsonString(SessionEventSchema, s));
    return { events: mergeSessionEvents([], events).events, whole: rec.whole };
  } catch {
    return { events: [], whole: false };
  }
}

function savePersisted(id: string, held: Held) {
  try {
    if (typeof localStorage === "undefined") return;
    // Only the last persistMaxEvents are written, so only they are serialised (工单 #291 #25).
    const cut = held.events.length > persistMaxEvents;
    const tail = cut ? held.events.slice(-persistMaxEvents) : held.events;
    localStorage.setItem(persistPrefix + id, keptRecord(held.whole && !cut, tail.map((e) => toJsonString(SessionEventSchema, e)), persistMaxEvents));
    const rawIdx = localStorage.getItem(persistIndexKey);
    const idx: string[] = rawIdx ? (JSON.parse(rawIdx) as string[]).filter((x) => x !== id) : [];
    idx.push(id);
    while (idx.length > keepAtMost) {
      const evicted = idx.shift();
      if (evicted) localStorage.removeItem(persistPrefix + evicted);
    }
    localStorage.setItem(persistIndexKey, JSON.stringify(idx));
  } catch {
    // Storage quota or unavailable; in-memory cache still holds the conversation.
  }
}

function cached(id: string): Held {
  const mem = kept.get(id);
  if (mem) return mem;
  const disk = loadPersisted(id);
  if (disk.events.length > 0) kept.set(id, disk);
  return disk;
}

function keep(id: string, held: Held) {
  kept.delete(id);
  kept.set(id, held);
  if (kept.size > keepAtMost) kept.delete(kept.keys().next().value!);
  persistSoon(id, held);
}

// Written to disk at most once a second while events stream in, and at once as the window goes (工单 #291 #25):
// a conversation being written no longer serialises itself every few dozen ms.
const persistEvery = 1000;
const unsaved = new Map<string, Held>();
let persistTimer: ReturnType<typeof setTimeout> | undefined;

function persistSoon(id: string, held: Held) {
  unsaved.set(id, held);
  persistTimer ??= setTimeout(persistNow, persistEvery);
}

function persistNow() {
  clearTimeout(persistTimer);
  persistTimer = undefined;
  const all = [...unsaved];
  unsaved.clear();
  for (const [id, held] of all) savePersisted(id, held);
}

if (typeof window !== "undefined") {
  window.addEventListener("pagehide", persistNow);
  document.addEventListener("visibilitychange", () => document.visibilityState === "hidden" && persistNow());
}

/** Forgets every conversation kept on this device, in memory and on disk (signing out). */
export function clearSessionEventCache() {
  kept.clear();
  dropPersistedSessionEvents();
}

/** Frees the disk copies of conversations (the ones in memory stay): storage is needed for something else. */
export function dropPersistedSessionEvents() {
  // Nor written later: what waited to be written goes too.
  clearTimeout(persistTimer);
  persistTimer = undefined;
  unsaved.clear();
  try {
    if (typeof localStorage === "undefined") return;
    const gone: string[] = [];
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k?.startsWith(persistPrefix)) gone.push(k);
    }
    for (const k of gone) localStorage.removeItem(k);
  } catch {
    // Nothing kept to remove.
  }
}

/**
 * A session's events (BASIC: a long tool output as its preview, read whole
 * when its row opens), followed while the page shows it: the stream picks
 * up after the last event it got when it breaks (as the Mac app did), strictly
 * deduplicating by server seq and waking immediately when connectivity returns
 * (工单 #115). last is the session's last event as the list knows it: the events
 * up to it show as soon as they are all in.
 */
export function useSessionEvents(sessionId: string, last: bigint): Conversation {
  const [got, setGot] = useState<{ id: string; events: SessionEvent[]; drafting: boolean }>(() => ({ id: sessionId, events: cached(sessionId).events, drafting: false }));
  // The reply being written, kept apart from the events (工单 #291 #26).
  const [drafts] = useState(draftCell);
  const live = useMemo(() => drafts.feed(sessionId), [drafts, sessionId]);
  const known = useRef(last);
  const wakeRef = useRef<(() => void) | null>(null);
  // Why reading broke, while nothing has come since (工单 #291 #21).
  const [broke, setBroke] = useState<{ id: string; error: unknown; retrying: boolean }>();
  known.current = last;
  useEffect(() => {
    wakeRef.current?.();
  }, [last]);

  useEffect(() => {
    const stop = new AbortController();
    const held = cached(sessionId);
    // Held in part: read again from the start, the held tail showing meanwhile.
    let whole = held.whole || held.events.length === 0;
    const firstHeld = held.events.find((e) => e.seq > 0n)?.seq ?? 0n;
    let caughtUp = held.events.length > 0 && held.whole;
    if (held.events.length > 0) setGot((g) => (g.id === sessionId ? g : { id: sessionId, events: held.events, drafting: false }));
    drafts.set(sessionId, "");
    let batch: SessionEvent[] = [];
    let draft = "";
    // The events as last shown: merged here, outside the state's updater, and kept (工单 #291 #25).
    let events = held.events;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const flush = () => {
      timer = undefined;
      const add = batch;
      batch = [];
      if (add.length) {
        const merged = mergeSessionEvents(events, add).events;
        if (merged !== events) {
          events = merged;
          keep(sessionId, { events, whole });
        }
      }
      // Only the reply growing: only what shows it draws again (工单 #291 #26).
      drafts.set(sessionId, draft);
      const drafting = draft !== "";
      setGot((g) => (g.id === sessionId && g.events === events && g.drafting === drafting ? g : { id: sessionId, events, drafting }));
    };

    let wakeSleep: (() => void) | null = null;
    const wake = () => {
      const fn = wakeSleep;
      wakeSleep = null;
      fn?.();
    };
    wakeRef.current = wake;
    const onOnline = () => wake();
    if (typeof window !== "undefined") window.addEventListener("online", onOnline);

    (async () => {
      let after = resumeAfter(held.events.map((e) => e.seq), held.whole);
      let broken = 0; // times in a row the stream broke with nothing received
      while (!stop.signal.aborted) {
        let again = 3000;
        // A stream that stays open a moment without failing is healthy again, even with nothing new to send (工单 #291 #21).
        const healthy = broken > 0 ? setTimeout(() => ((broken = 0), setBroke(undefined)), 2000) : undefined;
        try {
          for await (const e of local.streamSessionEvents({ sessionId, afterSeq: after, follow: true, partial: true, view: EventView.BASIC }, { signal: stop.signal })) {
            if (broken > 0) setBroke(undefined);
            broken = 0;
            if (e.kind.case === "agentDraft") {
              draft = e.kind.value.whole ? e.kind.value.text : draft + e.kind.value.text;
              timer ??= setTimeout(flush, 30);
              continue;
            }
            if (e.seq > 0n && e.seq <= after) continue; // strict seq deduplication on reconnect overlap
            if (e.seq > after) after = e.seq;
            // Read from the start up to the held tail: what is held is now the whole conversation.
            if (!whole && e.seq >= firstHeld) whole = true;
            batch.push(e);
            draft = "";
            if (!caughtUp && e.seq >= known.current) {
              caughtUp = true;
              clearTimeout(timer);
              flush();
            } else timer ??= setTimeout(flush, caughtUp ? 30 : 1000);
          }
        } catch (err) {
          clearTimeout(healthy);
          again = followAgainIn(broken++);
          if (!stop.signal.aborted) setBroke({ id: sessionId, error: err, retrying: false });
        }
        if (stop.signal.aborted) break;
        if (draft !== "") {
          draft = "";
          clearTimeout(timer);
          flush();
        }
        await new Promise<void>((resolve) => {
          const done = () => {
            clearTimeout(t);
            wakeSleep = null;
            stop.signal.removeEventListener("abort", done);
            resolve();
          };
          const t = setTimeout(done, again);
          wakeSleep = done;
          stop.signal.addEventListener("abort", done, { once: true });
        });
      }
    })();
    return () => {
      wakeRef.current = null;
      if (typeof window !== "undefined") window.removeEventListener("online", onOnline);
      stop.abort();
      clearTimeout(timer);
    };
  }, [sessionId]);
  const conv: Conversation = got.id === sessionId ? { events: got.events, drafting: got.drafting, live } : { events: cached(sessionId).events, drafting: false, live };
  if (!broke || broke.id !== sessionId) return conv;
  const retry = () => {
    setBroke((b) => (b ? { ...b, retrying: true } : b));
    wakeRef.current?.();
  };
  return { ...conv, failed: { error: broke.error, retrying: broke.retrying, retry } };
}

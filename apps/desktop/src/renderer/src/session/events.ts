import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { fromJsonString, toJsonString } from "@bufbuild/protobuf";
import { EventView, SessionEventSchema, type SessionEvent } from "@aide/proto/session";
import { mergeSessionEvents } from "@aide/core";
import { local } from "../api";
import { keptRecord, readKeptRecord } from "./keep";
import { followAgainIn } from "./retry";
import { eventSegment, eventSegmentMost, joinEarlier, joinTail, readsOn, readsTail, shownOf, unbroken, type Segment } from "./segments";

/**
 * A session's stored events, whether the agent is writing a reply (drafting), and that reply (live, read with
 * useLiveDraft: it grows every few dozen ms, and only what shows it draws again, not the page, 工单 #291 #26);
 * failed: why its events could not be read (工单 #291 #21), until some are, with a way to try again now (it tries
 * again by itself meanwhile); earlier: the events before these, while there are some not read yet (工单 #308).
 */
export type Conversation = { events: SessionEvent[]; drafting: boolean; live: LiveDraft; failed?: ReadFailure; earlier?: Earlier };

/** The part of a conversation before what is read of it: load reads a segment more, reach reads back to the event seq. */
export type Earlier = { state: "idle" | "loading" | "failed"; load: () => void; reach: (seq: bigint) => void };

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
 * so restarting the app shows them at once. One kept only in part (its last
 * persistMaxEvents) goes on after its last event too; what is before it is
 * read as the person scrolls up (工单 #308).
 */
export type Held = Segment<SessionEvent>;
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
    return unbroken({ events: mergeSessionEvents([], events).events, whole: rec.whole });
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

/** What a page shows of what is held (shownOf), and whether it is all there is. */
const viewOf = (held: Held, from?: bigint) => ({ events: shownOf(held, from), whole: held.whole });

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
 * up to it show as soon as they are all in. A long conversation opens on its last
 * segment, the earlier ones read as they are asked for (segments.ts, 工单 #308).
 */
export function useSessionEvents(sessionId: string, last: bigint): Conversation {
  const [got, setGot] = useState(() => ({ id: sessionId, ...viewOf(cached(sessionId)), drafting: false }));
  // The reply being written, kept apart from the events (工单 #291 #26).
  const [drafts] = useState(draftCell);
  const live = useMemo(() => drafts.feed(sessionId), [drafts, sessionId]);
  const known = useRef(last);
  const wakeRef = useRef<(() => void) | null>(null);
  // Why reading broke, while nothing has come since (工单 #291 #21).
  const [broke, setBroke] = useState<{ id: string; error: unknown; retrying: boolean }>();
  known.current = last;
  const [earlier, setEarlier] = useState<{ id: string; state: Earlier["state"] }>({ id: sessionId, state: "idle" });
  // How the page asks for the events before these: the running effect's.
  const back = useRef<Pick<Earlier, "load" | "reach">>({ load: () => {}, reach: () => {} });
  useEffect(() => {
    wakeRef.current?.();
  }, [last]);

  useEffect(() => {
    const stop = new AbortController();
    // What is held, as last shown and kept: changed here only, outside the state's updater (工单 #291 #25).
    let held = cached(sessionId);
    let view = viewOf(held);
    let caughtUp = held.events.length > 0;
    if (caughtUp) setGot((g) => (g.id === sessionId ? g : { id: sessionId, ...view, drafting: false }));
    setEarlier({ id: sessionId, state: "idle" });
    drafts.set(sessionId, "");
    let batch: SessionEvent[] = [];
    let draft = "";
    // from: where the page shows from, while events only came in at the end.
    const hold = (next: Held, from?: bigint) => {
      held = next;
      view = viewOf(held, from);
      keep(sessionId, held);
    };
    let timer: ReturnType<typeof setTimeout> | undefined;
    const flush = () => {
      timer = undefined;
      const add = batch;
      batch = [];
      if (add.length) {
        const merged = mergeSessionEvents(held.events, add).events;
        if (merged !== held.events) hold({ ...held, events: merged }, view.events[0]?.seq);
      }
      // Only the reply growing: only what shows it draws again (工单 #291 #26).
      drafts.set(sessionId, draft);
      const drafting = draft !== "";
      setGot((g) => (g.id === sessionId && g.events === view.events && g.whole === view.whole && g.drafting === drafting ? g : { id: sessionId, ...view, drafting }));
    };

    // Earlier events, one reading at a time: page after page until enough (工单 #308).
    let reading = false;
    const readEarlier = async (enough: () => boolean, limit: number, then = limit) => {
      if (reading || held.whole || held.events.length === 0) return;
      reading = true;
      setEarlier({ id: sessionId, state: "loading" });
      let state: Earlier["state"] = "idle";
      try {
        do {
          const before = held.events[0].seq;
          const page = await local.listSessionEvents({ sessionId, beforeSeq: before, limit, view: EventView.BASIC }, { signal: stop.signal });
          // The last segment took the place of an old copy meanwhile: what was before that copy does not join it.
          if (held.events[0].seq !== before) continue;
          hold(joinEarlier(held, page.events, page.hasMoreBefore));
          limit = then;
        } while (!held.whole && !enough());
      } catch {
        state = "failed";
      }
      reading = false;
      if (stop.signal.aborted) return;
      setEarlier({ id: sessionId, state });
      flush();
    };
    back.current = {
      load: () => {
        const first = view.events[0]?.seq ?? 0n;
        void readEarlier(() => view.events[0].seq < first, eventSegment, eventSegmentMost);
      },
      reach: (seq) => void readEarlier(() => view.events[0].seq <= seq, eventSegmentMost),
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
      let after = held.events.at(-1)?.seq ?? 0n;
      let tail = readsTail(after, known.current);
      if (!tail && after === 0n) held = { events: [], whole: true }; // read from its start
      let broken = 0; // times in a row the stream broke with nothing received
      const recovered = () => {
        broken = 0;
        setBroke(undefined);
        setEarlier((x) => (x.state === "failed" ? { ...x, state: "idle" } : x)); // asked for again, if still wanted
      };
      while (!stop.signal.aborted) {
        let again = 3000;
        let healthy: ReturnType<typeof setTimeout> | undefined;
        try {
          if (tail) {
            const page = await local.listSessionEvents({ sessionId, limit: eventSegment, view: EventView.BASIC }, { signal: stop.signal });
            hold(joinTail(held, page.events, page.hasMoreBefore));
            after = held.events.at(-1)?.seq ?? 0n;
            tail = false;
            caughtUp = after > 0n;
            if (broken > 0) recovered();
            flush();
          }
          if (readsOn(held)) void readEarlier(() => !readsOn(held), eventSegment);
          // A stream that stays open a moment without failing is healthy again, even with nothing new to send (工单 #291 #21).
          if (broken > 0) healthy = setTimeout(recovered, 2000);
          for await (const e of local.streamSessionEvents({ sessionId, afterSeq: after, follow: true, partial: true, view: EventView.BASIC }, { signal: stop.signal })) {
            if (broken > 0) recovered();
            if (e.kind.case === "agentDraft") {
              draft = e.kind.value.whole ? e.kind.value.text : draft + e.kind.value.text;
              timer ??= setTimeout(flush, 30);
              continue;
            }
            if (e.seq > 0n && e.seq <= after) continue; // strict seq deduplication on reconnect overlap
            if (e.seq > after) after = e.seq;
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
  const first = useMemo(() => viewOf(cached(sessionId)), [sessionId]);
  const now = got.id === sessionId ? got : { ...first, drafting: false };
  const conv: Conversation = {
    events: now.events,
    drafting: now.drafting,
    live,
    earlier:
      now.whole || now.events.length === 0
        ? undefined
        : { state: earlier.id === sessionId ? earlier.state : "idle", load: () => back.current.load(), reach: (seq) => back.current.reach(seq) },
  };
  if (!broke || broke.id !== sessionId) return conv;
  const retry = () => {
    setBroke((b) => (b ? { ...b, retrying: true } : b));
    wakeRef.current?.();
  };
  return { ...conv, failed: { error: broke.error, retrying: broke.retrying, retry } };
}

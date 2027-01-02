import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Step } from "@aide/core";
import { Icon } from "../icons";
import { keys } from "../platform";
import type { Earlier } from "./events";
import { findHits, folded, hitAt, maySay, startAt, stepHit, type Hit } from "./findLogic";
import { mark, rangesIn } from "./findMarks";
import { shownWords } from "./markdown/plain";
import { useOpenChat } from "./openChat";

/** Where the person is: the row at the top of the view (its index), or the one just brought there; whether its start is above the view; and whether it is the conversation's end. */
export type Place = { row: number; past: boolean; end: boolean };

/** What a conversation's frame gives those that go about in it (Chat.tsx ChatFrame). */
export type ConversationView = {
  /** The list its rows are drawn in. */
  list: HTMLElement | null;
  place: () => Place;
  /** How much of its bottom something is over: the message box, a turn's controls. */
  under: number;
  /** Brings a row into view, drawing it first if need be; `then` gets its element. */
  bring: (key: string, o?: { block?: "center" | "start"; flash?: boolean; then?: (row: HTMLElement) => void }) => void;
  /** Back to its end, as the button there goes. */
  toEnd: () => void;
  /** Whether a place in a drawn row is in sight, clear of what is over the conversation's edges. */
  inSight: (r: Range) => boolean;
  /** Brings a place in a drawn row to the middle of the view. */
  centre: (r: Range) => void;
};

type Row = { key: string; it: Step };
type Found = { q: string; hits: Hit[] };
const nothing: Found = { q: "", hits: [] };
/** How long the conversation is read at a time for the words, so that typing never waits for it. */
const SLICE_MS = 12;

/** A row's words: as written, or as Markdown to read first. Work steps and notes have none: what was said is searched. */
const wordsOf = (it: Step): { plain?: string; markdown?: string } =>
  it.kind === "user" ? { plain: it.text } : it.kind === "agent" || it.kind === "message" ? { markdown: it.text } : it.kind === "question" ? { plain: it.question.items.map((x) => x.text).join(" ") } : {};

/**
 * Find in the open conversation: ⌘F opens the bar (again with the keyboard in it, the search of every task). It counts
 * the words in the whole conversation, the rows not drawn too, and has the part not read yet read (onReadAll); ↩ and ⇧↩
 * go from one to the next, each brought into view and marked. Esc closes it and gives the keyboard back.
 */
export function Find({ rows, earlier, view, covered, onReadAll }: { rows: readonly Row[]; earlier?: Earlier; view: ConversationView; covered: boolean; onReadAll: (on: boolean) => void }) {
  const { t } = useTranslation("session");
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [found, setFound] = useState(nothing);
  const [at, setAt] = useState<Hit>();
  const field = useRef<HTMLInputElement>(null);
  const back = useRef<Element | null>(null);
  const v = useRef(view);
  v.current = view;
  const q = open ? folded(query.trim()) : "";

  const close = (giveBack: boolean) => {
    setOpen(false);
    setAt(undefined);
    if (giveBack && back.current instanceof HTMLElement && back.current.isConnected) back.current.focus({ preventScroll: true });
    back.current = null;
  };
  useOpenChat("find", covered ? undefined : () => {
    if (open && document.activeElement === field.current) {
      close(false);
      return false;
    }
    if (!open) back.current = document.activeElement;
    setOpen(true);
    field.current?.focus();
    field.current?.select();
    return true;
  });
  useEffect(() => {
    if (covered) close(false);
  }, [covered]);
  useEffect(() => {
    if (open) field.current?.select();
  }, [open]);

  const readAll = q !== "";
  useEffect(() => onReadAll(readAll), [readAll]); // eslint-disable-line react-hooks/exhaustive-deps

  // The replies' words as they read, kept while the bar is open.
  const [read] = useState(() => new Map<string, string[]>());
  useEffect(() => {
    if (!open) read.clear();
  }, [open, read]);
  useEffect(() => {
    if (q === "") return setFound(nothing);
    let stop = false;
    void (async () => {
      let since = performance.now();
      for (const { it } of rows) {
        const { markdown } = wordsOf(it);
        if (markdown === undefined || read.has(markdown) || !maySay(markdown, q)) continue;
        read.set(markdown, shownWords(markdown).map(folded));
        if (performance.now() - since < SLICE_MS) continue;
        await new Promise((r) => setTimeout(r));
        if (stop) return;
        since = performance.now();
      }
      const texts = ({ plain, markdown }: ReturnType<typeof wordsOf>) => (plain !== undefined ? [folded(plain)] : (read.get(markdown ?? "") ?? []));
      setFound({ q, hits: findHits(rows, q, (i) => texts(wordsOf(rows[i].it))) });
    })();
    return () => void (stop = true);
  }, [rows, q, read]);

  const gone = useRef(0);
  const go = (h: Hit | undefined) => {
    setAt(h);
    if (!h) return;
    const q = found.q;
    const place = (row: HTMLElement) => {
      const all = rangesIn(row, q);
      return all[Math.min(h.nth, all.length - 1)] as Range | undefined;
    };
    const mine = ++gone.current;
    // Again over the next frames: a row just drawn folds, and it and the rows around it take their heights, after it is brought.
    const show = (row: HTMLElement, frames = 6) => {
      const r = place(row);
      if (!r || gone.current !== mine) return;
      const at = r.startContainer.parentElement;
      const fold = at?.closest<HTMLDetailsElement>("details:not([open])");
      if (fold) fold.open = true;
      // Past the first lines a long message of one's own is folded after: opened, as its own button does.
      const bub = at?.closest(".bub.folded");
      if (bub && r.getBoundingClientRect().bottom > bub.getBoundingClientRect().bottom) bub.parentElement?.querySelector<HTMLElement>(".um-fold")?.click();
      if (!v.current.inSight(r)) v.current.centre(r);
      if (frames > 0) requestAnimationFrame(() => show(row, frames - 1));
    };
    const row = v.current.list?.querySelector<HTMLElement>(`[data-step-key="${CSS.escape(h.key)}"]`);
    const r = row && place(row);
    if (r && v.current.inSight(r) && !r.startContainer.parentElement?.closest(".bub.folded, details:not([open])")) return;
    v.current.bring(h.key, { then: (row) => show(row) });
  };
  // Other words start from where the person is; the same ones stay where they are while the conversation grows at either end.
  const words = useRef("");
  useEffect(() => {
    const { q, hits } = found;
    const same = words.current === q;
    words.current = q;
    const i = same ? hitAt(hits, at) : -1;
    if (i >= 0) return setAt(hits[i]);
    const from = v.current.place();
    go(hits[startAt(hits, at ? { row: at.row, end: false } : { row: from.row, end: from.end })]);
  }, [found]); // eslint-disable-line react-hooks/exhaustive-deps

  // Marked in the rows drawn, again as they come and go or change (a code block's colours come later).
  const { list } = view;
  useEffect(() => {
    if (!list || found.hits.length === 0) return;
    const has = new Set(found.hits.map((h) => h.key));
    let frame = 0;
    const paint = () => {
      const all: Range[] = [];
      let now: Range | undefined;
      for (const row of list.querySelectorAll<HTMLElement>("[data-step-key]")) {
        const key = row.dataset.stepKey!;
        if (!has.has(key)) continue;
        const rs = rangesIn(row, found.q);
        if (key === at?.key) now = rs[Math.min(at.nth, rs.length - 1)];
        all.push(...rs);
      }
      mark(all, now);
    };
    paint();
    const changes = new MutationObserver(() => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(paint);
    });
    changes.observe(list, { childList: true, subtree: true, characterData: true });
    return () => {
      changes.disconnect();
      cancelAnimationFrame(frame);
      mark([], undefined);
    };
  }, [list, found, at]);

  if (!open) return null;
  const n = found.hits.length;
  const i = hitAt(found.hits, at);
  const step = (d: 1 | -1) => go(found.hits[stepHit(i, d, n)]);
  const reading = earlier !== undefined && earlier.state !== "failed";
  return (
    <div className="findbar-at">
      <div className="findbar" role="search" aria-label={t("find.label")}>
        <Icon name="search" className="sm" />
        <input
          ref={field}
          autoFocus
          value={query}
          placeholder={t("find.label")}
          aria-label={t("find.label")}
          spellCheck={false}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || (e.key !== "Enter" && e.key !== "Escape")) return;
            e.preventDefault();
            e.stopPropagation();
            if (e.key === "Escape") close(true);
            else step(e.shiftKey ? -1 : 1);
          }}
        />
        {q !== "" && (
          <span className={`findbar-n ${n === 0 && !earlier && found.q === q ? "none" : ""}`} role="status">
            {/* The part of the conversation not read yet: on its way, or it could not be read. */}
            {reading && <span className="busy quiet" title={t("chat.earlier.loading")} aria-hidden="true"><i /></span>}
            {earlier?.state === "failed" && (
              <button type="button" className="tb" title={t("chat.earlier.failed")} aria-label={`${t("chat.earlier.failed")} ${t("chat.retry")}`} onClick={() => earlier.reach(1n)}>
                <Icon name="warn" className="sm" />
              </button>
            )}
            {n > 0 ? `${i + 1}/${n}` : !earlier && found.q === q ? t("find.none") : ""}
          </span>
        )}
        <button type="button" className="tb" title={`${t("find.previous")} ${keys("Shift+Enter")}`} aria-label={t("find.previous")} disabled={n === 0} onClick={() => step(-1)}>
          <Icon name="chevD" className="up" />
        </button>
        <button type="button" className="tb" title={`${t("find.next")} ${keys("Enter")}`} aria-label={t("find.next")} disabled={n === 0} onClick={() => step(1)}>
          <Icon name="chevD" />
        </button>
        <button type="button" className="tb" title={t("find.close")} aria-label={t("find.close")} onClick={() => close(true)}>
          <Icon name="x" />
        </button>
      </div>
    </div>
  );
}

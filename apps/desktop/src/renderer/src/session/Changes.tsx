import { createContext, memo, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Code, ConnectError } from "@connectrpc/connect";
import { useTranslation } from "react-i18next";
import { Workspace } from "@aide/proto/identity";
import { SessionStatus, type DiffStat, type Session } from "@aide/proto/session";
import { local } from "../api";
import { Icon } from "../icons";
import { Picker } from "../Picker";
import { errorText, reasonText, useStore } from "../store";
import {
  anchorOf,
  draftText,
  fileNamed,
  followOutbox,
  groupByDir,
  keepTyped,
  loadNotes,
  markNotesSent,
  noteOn,
  notesMessage,
  openNotes,
  parseDiff,
  reanchor,
  saveNotes,
  splitPath,
  type DiffFile,
  type DiffLine,
  type DiffNote,
  type NoteDraft,
  type NoteSide,
} from "../diffNotes";
import { desktopOutbox, useSessionOutbox } from "./outbox";

/** base..head: the snapshot the pages are of; a page of another is not joined to them. */
type Loaded = { text: string; files: DiffFile[]; truncated: boolean; next: bigint; stat?: DiffStat; base: string; head: string; repo: string; others: string[] };
type Anchor = { path: string; side: NoteSide; line: number; text: string };
/**
 * The one note being written: a new one on a line, or an existing one edited; body: its text as the editor opened. What
 * is typed stays in the editor (NoteEditor) until saved: a key press draws the editor, not every line (工单 #291 #28);
 * it is kept on this too (typed), for an editor drawn anew as the diff is read again (工单 #297 #16).
 */
type Editing = NoteDraft & { id?: string; at?: Anchor };

/** Opens the changes at a file a reply names (工单 #248: a deliverable's tag); none where there are no changes to open. */
export const OpenInChanges = createContext<((path: string, turn?: number) => void) | undefined>(undefined);

/** A file to show, as a deliverable's tag asked: n tells one ask from the next of the same path. */
export type ChangesFocus = { path: string; turn?: number; n: number };

/** Whether aided refused with no reason key the app could say. */
const refusedPlainly = (e: unknown) => e instanceof ConnectError && e.code === Code.FailedPrecondition && reasonText(e) === undefined;

/** Files open at first: all of a small diff, and any with notes. */
const openAtFirst = 6;

/** Lines of a file drawn at first; the rest on a click, so a very large diff does not draw every line (工单 #291 #28). */
const linesAtFirst = 400;

const noNotes: DiffNote[] = [];
const noToggle = () => {};

/**
 * A session's changes (工单 #188), over its conversation while open: the files its turns changed since it began, each
 * with its +/− counts and, opened, its hunks; the owner's notes on their lines, kept on this computer; and one button
 * that sends the open notes to the agent as one message, as the message box would. Read again as a turn ends.
 */
export function Changes({ s, focus }: { s: Session; focus?: ChangesFocus }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const inPlace = s.workspace === Workspace.IN_PLACE;
  const [data, setData] = useState<Loaded>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [notes, setNotes] = useState<DiffNote[]>(() => loadNotes(s.sessionId));
  const [shown, setShown] = useState<Set<string>>(new Set());
  const [editing, setEditing] = useState<Editing>();
  // Turn selector & step-by-file review mode (工单 #255).
  const [turns, setTurns] = useState<{ turn: number; files: number }[]>([]);
  const [selectedTurn, setSelectedTurn] = useState<number>(focus?.turn ?? 0); // 0 = all cumulative changes
  const [stepMode, setStepMode] = useState(false);
  const [stepIndex, setStepIndex] = useState(0);
  // The message the notes last went in: how it went is the queued message's, as its notes follow it (工单 #291 #9).
  const [sentId, setSentId] = useState("");
  const [enqueueError, setEnqueueError] = useState("");
  // Directories folded by the owner; the file asked for, shown, and the one asked for that is not among them.
  const [folded, setFolded] = useState<Set<string>>(new Set());
  const [focused, setFocused] = useState("");
  const [missing, setMissing] = useState("");
  const asked = useRef(0);
  const seq = useRef(0);
  const loaded = useRef(false);

  useEffect(() => saveNotes(s.sessionId, notes), [s.sessionId, notes]);

  // Reload notes if the composer attached and delivered them externally (#255).
  useEffect(() => {
    const onChanged = (ev: Event) => {
      if ((ev as CustomEvent).detail !== s.sessionId) return;
      setNotes((prev) => {
        const next = loadNotes(s.sessionId);
        return JSON.stringify(prev) === JSON.stringify(next) ? prev : next;
      });
    };
    window.addEventListener("aide-diffnotes-changed", onChanged);
    return () => window.removeEventListener("aide-diffnotes-changed", onChanged);
  }, [s.sessionId]);

  // Load turn checkpoints so owner can review changes by individual turn (#255).
  useEffect(() => {
    if (inPlace) return;
    let live = true;
    local.listSessionCheckpoints({ sessionId: s.sessionId }).then(
      (res) => {
        if (!live) return;
        const list = res.checkpoints
          .filter((c) => c.turn > 0)
          .map((c) => ({ turn: c.turn, files: c.diffStat?.filesChanged ?? 0 }))
          .sort((a, b) => a.turn - b.turn);
        setTurns(list);
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [s.sessionId, inPlace, s.progress?.turnCount]);

  const take = useCallback((d: Loaded) => {
    setData(d);
    setError("");
    setStepIndex((idx) => (d.files.length === 0 ? 0 : Math.min(idx, d.files.length - 1)));
    setNotes((n) => reanchor(n, d.files, !d.truncated));
    if (!loaded.current) {
      loaded.current = true;
      const noted = new Set(loadNotes(s.sessionId).map((n) => n.path));
      setShown(new Set(d.files.filter((f) => !f.binary && (d.files.length <= openAtFirst || noted.has(f.path) || noted.has(f.oldPath))).map((f) => f.path)));
    }
  }, [s.sessionId]);

  const load = useCallback(() => {
    const mine = ++seq.current;
    setBusy(true);
    local.getDiff({ sessionId: s.sessionId, turn: selectedTurn }).then(
      (r) => mine === seq.current && take({ text: r.diff, files: parseDiff(r.diff), truncated: r.truncated, next: r.nextOffset, stat: r.stat, base: r.baseCommit, head: r.headCommit, repo: r.repository, others: r.otherRepositories }),
      // An Aide of before 工单 #314 refuses these, and gives no reason to say.
      (e) => mine === seq.current && setError(inPlace && refusedPlainly(e) ? t("changes.inPlaceOld") : errorText(e)),
    ).finally(() => mine === seq.current && setBusy(false));
  }, [s.sessionId, inPlace, selectedTurn, take, t]);

  // Read again as a turn ends or when switching turn view (#255).
  useEffect(load, [load, s.status, s.progress?.turnCount]);

  const more = () => {
    if (!data) return;
    const mine = ++seq.current;
    setBusy(true);
    local.getDiff({ sessionId: s.sessionId, turn: selectedTurn, offset: data.next }).then(
      (r) => {
        if (mine !== seq.current) return;
        if (r.baseCommit !== data.base || r.headCommit !== data.head) return load();
        const text = data.text + r.diff;
        take({ ...data, text, files: parseDiff(text), truncated: r.truncated, next: r.nextOffset });
      },
      (e) => mine === seq.current && st.fail(e),
    ).finally(() => mine === seq.current && setBusy(false));
  };

  // A turn's end asked for what that turn changed (#325).
  useEffect(() => {
    if (focus?.turn === undefined || focus.n === asked.current) return;
    asked.current = focus.n;
    setSelectedTurn(focus.turn);
    setStepIndex(0);
    setMissing("");
  }, [focus]);
  // A deliverable's tag asked for a file: open it and its directory, and bring it into sight; or say it is not here.
  useEffect(() => {
    if (!focus || focus.turn !== undefined || focus.n === asked.current || (!data && error === "")) return;
    asked.current = focus.n;
    const f = data && fileNamed(data.files, focus.path);
    setMissing(f ? "" : focus.path);
    setFocused(f ? f.path : "");
    if (!f) return;
    if (data) {
      const idx = data.files.findIndex((x) => x.path === f.path);
      if (idx >= 0) setStepIndex(idx);
    }
    setShown((x) => new Set(x).add(f.path));
    setFolded((x) => {
      const y = new Set(x);
      y.delete(splitPath(f.path).dir);
      return y;
    });
  }, [focus, data, error]);
  useEffect(() => {
    if (focused !== "") document.querySelector(`.chg-file[data-path="${CSS.escape(focused)}"]`)?.scrollIntoView({ block: "start" });
  }, [focused]);
  const groups = useMemo(() => (data ? groupByDir(data.files) : []), [data]);
  const flatFiles = useMemo(() => data?.files ?? [], [data]);
  const activeStepFile = stepMode ? flatFiles[stepIndex] : undefined;

  const activeTurn = selectedTurn || (s.progress?.turnCount ?? 0);
  const turnNotes = useMemo(
    () => (selectedTurn > 0 ? notes.filter((n) => !n.turn || n.turn === selectedTurn) : notes),
    [notes, selectedTurn],
  );
  const open = openNotes(turnNotes);
  const stale = turnNotes.filter((n) => n.stale);
  const why = s.createdBy !== "owner" ? t("changes.notYours") : s.status === SessionStatus.ARCHIVED ? t("changes.archived") : "";
  const running = [SessionStatus.QUEUED, SessionStatus.PREPARING, SessionStatus.RUNNING, SessionStatus.WAITING_INPUT].includes(s.status);
  const where = (n: DiffNote) =>
    t(n.stale ? "changes.whereStale" : "changes.where", { path: n.path, line: n.line, side: t(n.side === "new" ? "changes.sideNew" : "changes.sideOld") });
  // Delivered once the queued message went, failed while it failed, nothing once cancelled (工单 #291 #9).
  const carried = sentId ? notes.filter((n) => n.outboxId === sentId) : [];
  const sendStatus: "" | "sending" | "delivered" | "failed" =
    enqueueError !== "" ? "failed"
      : carried.length === 0 ? ""
        : carried.some((n) => n.delivery === "failed") ? "failed"
          : carried.some((n) => n.delivery !== "delivered") ? "sending"
            : "delivered";
  const queue = useSessionOutbox(s.sessionId);
  const sendError = enqueueError || (queue.find((x) => x.id === sentId)?.error ?? "");
  const told = useRef("");
  useEffect(() => {
    if (sendStatus !== "delivered" || told.current === sentId) return;
    told.current = sentId;
    st.show(t("changes.sent", { count: carried.length }));
  }, [sendStatus, sentId]); // eslint-disable-line react-hooks/exhaustive-deps
  const send = async () => {
    if (open.length === 0 || why !== "" || sendStatus === "sending") return;
    setEnqueueError("");
    try {
      const payload = notesMessage(open, t("changes.intro", { count: open.length }), where);
      const item = desktopOutbox().enqueue(s.sessionId, payload, [], s.progress?.lastEventSeq);
      // In the queue is not delivered: the notes follow the message from here (工单 #291 #9).
      let next = markNotesSent(s.sessionId, open.map((n) => n.id), item.id);
      const now = desktopOutbox().outcome(item.id);
      if (now && now !== "sending") saveNotes(s.sessionId, (next = followOutbox(next, { [item.id]: now })));
      setNotes(next);
      setSentId(item.id);
    } catch (e) {
      setEnqueueError(errorText(e));
    }
  };

  // Kept the same from render to render, so the files and lines that do not change are not drawn again (工单 #291 #28).
  const latest = useRef({ editing, activeTurn });
  latest.current = { editing, activeTurn };
  const save = useCallback((text: string) => {
    const { editing, activeTurn } = latest.current;
    if (!editing) return;
    const body = text.trim();
    if (body === "") return setEditing(undefined);
    const { id, at } = editing;
    // Changed, it goes again: no longer the one a message carried (工单 #291 #9).
    if (id) setNotes((ns) => ns.map((n) => (n.id === id ? { ...n, body, delivery: "pending", outboxId: undefined } : n)));
    else if (at) setNotes((ns) => [...ns, { id: crypto.randomUUID(), ...at, body, resolved: false, stale: false, at: Date.now(), turn: activeTurn || undefined, delivery: "pending" }]);
    setEditing(undefined);
    setEnqueueError("");
  }, []);
  const actions = useMemo<NoteActions>(() => ({
    edit: (n) => setEditing({ id: n.id, body: n.body }),
    remove: (n) => setNotes((ns) => ns.filter((x) => x.id !== n.id)),
    resolve: (n) => setNotes((ns) => ns.map((x) => (x.id === n.id ? { ...x, resolved: !x.resolved } : x))),
  }), []);
  const editor = useMemo<Editor>(() => ({ setEditing, save }), [save]);
  const toggleFile = useCallback((path: string) => setShown((x) => {
    const y = new Set(x);
    if (!y.delete(path)) y.add(path);
    return y;
  }), []);
  // Each file's notes, the same list while they do not change.
  const notesOf = useMemo(() => {
    const m = new Map<string, DiffNote[]>();
    for (const f of flatFiles) {
      const ns = turnNotes.filter((n) => n.path === f.path || n.path === f.oldPath);
      if (ns.length) m.set(f.path, ns);
    }
    return m;
  }, [turnNotes, flatFiles]);

  const stat = data?.stat;
  const hint = why !== "" ? why : running && open.length > 0 ? t("changes.running") : "";
  return (
    <section className="chg" aria-label={t("changes.label")}>
      <div className="chg-bar">
        <b>{t("changes.label")}</b>
        {stat && stat.filesChanged > 0 && (
          <span className="dim">
            {t("changes.stat", { files: stat.filesChanged })} <span className="chg-plus">+{stat.insertions}</span> <span className="chg-minus">−{stat.deletions}</span>
          </span>
        )}
        {!inPlace && turns.length > 0 && (
          <Picker
            size="sm"
            label={t("changes.turnSelect")}
            value={selectedTurn}
            onChange={(v) => {
              setSelectedTurn(v);
              setStepIndex(0);
            }}
            options={[
              { value: 0, label: t("changes.allTurns") },
              ...turns.map((tn) => ({ value: tn.turn, label: t("changes.turnOption", { turn: tn.turn, files: tn.files }) })),
            ]}
          />
        )}
        {flatFiles.length > 0 && (
          <button
            type="button"
            className={`btn sm ${stepMode ? "primary" : ""}`}
            aria-pressed={stepMode}
            onClick={() => setStepMode((m) => !m)}
          >
            {t("changes.stepMode")}
          </button>
        )}
        <button className="tb" title={t("changes.refresh")} aria-label={t("changes.refresh")} disabled={busy} onClick={load}>
          {busy ? <span className="mini-spin" /> : <Icon name="retry" />}
        </button>
        <span className="chg-gap" />
        {sendStatus === "delivered" && <span className="chip" role="status">{t("changes.deliveredInPlace")}</span>}
        {sendStatus === "failed" && <span className="chip chg-stale-chip" role="alert" title={sendError}>{t("changes.sendFailed")}</span>}
        <button className="btn sm primary" disabled={open.length === 0 || why !== "" || sendStatus === "sending"} title={open.length === 0 ? t("changes.sendNone") : undefined} onClick={() => void send()}>
          {sendStatus === "sending" ? t("changes.sending") : <>{t("changes.send")}<span className="btn-n">{open.length}</span></>}
        </button>
      </div>
      {hint !== "" && (
        <div className="chg-hint">
          <Icon name="info" />
          <span>{hint}</span>
        </div>
      )}
      {data && data.repo !== "" && error === "" && (
        <div className="chg-hint chg-repo">
          <Icon name="folder" />
          <span>
            {t("changes.repo", { repo: data.repo })}
            {data.others.length > 0 && <> {t("changes.otherRepos", { repos: data.others.join(t("changes.repoSep")) })}</>}
          </span>
        </div>
      )}
      {stepMode && flatFiles.length > 0 && (
        <div className="chg-step-bar" role="navigation" aria-label={t("changes.stepMode")}>
          <button type="button" className="btn sm" disabled={stepIndex <= 0} onClick={() => setStepIndex((i) => Math.max(0, i - 1))}>
            ← {t("changes.prevFile")}
          </button>
          <span className="mono dim">
            {stepIndex + 1} / {flatFiles.length} · {activeStepFile?.path}
          </span>
          <button type="button" className="btn sm" disabled={stepIndex >= flatFiles.length - 1} onClick={() => setStepIndex((i) => Math.min(flatFiles.length - 1, i + 1))}>
            {t("changes.nextFile")} →
          </button>
        </div>
      )}
      <div className="chg-scroll">
        {error !== "" ? (
          <p className="chg-empty" role="alert">{error}</p>
        ) : !data ? (
          <p className="chg-empty">{t("changes.loading")}</p>
        ) : data.base === "" ? (
          <p className="chg-empty">{t("changes.noBase")}</p>
        ) : data.files.length === 0 ? (
          <p className="chg-empty">{t(inPlace ? "changes.noneInPlace" : running ? "changes.noneYetRunning" : "changes.none")}</p>
        ) : null}
        {missing !== "" && (
          <p className="chg-miss" role="status">
            <Icon name="info" className="sm" />
            <span>{t("changes.notHere", { name: splitPath(missing.replace(/\\/g, "/")).name })}</span>
            <button className="link" onClick={() => void navigator.clipboard.writeText(missing).then(() => st.show(t("changes.pathCopied")))}>
              {t("changes.copyPath")}
            </button>
          </p>
        )}
        {stale.length > 0 && (
          <div className="chg-stale" role="group" aria-label={t("changes.staleTitle")}>
            <h4>{t("changes.staleTitle")}</h4>
            <p className="dim">{t("changes.staleHint")}</p>
            {stale.map((n) => (
              <NoteCard key={n.id} n={n} place={where(n).replace(/^- /, "")} actions={actions} editor={editor} editing={editing} />
            ))}
          </div>
        )}
        {stepMode && activeStepFile ? (
          <FileDiff
            key={activeStepFile.path}
            f={activeStepFile}
            open={true}
            focused={true}
            toggle={noToggle}
            notes={notesOf.get(activeStepFile.path) ?? noNotes}
            actions={actions}
            editor={editor}
            editing={editing}
          />
        ) : (
          groups.map((g) => {
            const closed = folded.has(g.dir);
            const name = g.dir === "" ? t("changes.top") : g.dir;
            return (
              <div key={g.dir} className="chg-dir" role="group" aria-label={t("changes.dirLabel", { dir: name })}>
                <button
                  className="chg-dh"
                  aria-expanded={!closed}
                  onClick={() => setFolded((x) => {
                    const y = new Set(x);
                    if (!y.delete(g.dir)) y.add(g.dir);
                    return y;
                  })}
                >
                  <Icon name={closed ? "chevR" : "chevD"} className="sm" />
                  <Icon name="folder" className="sm" />
                  <span className="chg-dpath" title={name}>{name}</span>
                  <span className="dim chg-dn">{t("changes.dirFiles", { count: g.files.length })}</span>
                  <span className="chg-gap" />
                  <span className="chg-n"><span className="chg-plus">+{g.adds}</span> <span className="chg-minus">−{g.dels}</span></span>
                </button>
                {!closed && g.files.map((f) => (
                  <FileDiff
                    key={f.path}
                    f={f}
                    open={shown.has(f.path)}
                    focused={f.path === focused}
                    toggle={toggleFile}
                    notes={notesOf.get(f.path) ?? noNotes}
                    actions={actions}
                    editor={editor}
                    editing={editing}
                  />
                ))}
              </div>
            );
          })
        )}
        {data?.truncated && (
          <div className="chg-more">
            <span className="dim">{t("changes.truncated")}</span>
            <button className="btn sm" disabled={busy} onClick={more}>{t("changes.more")}</button>
          </div>
        )}
      </div>
    </section>
  );
}

type NoteActions = { edit: (n: DiffNote) => void; remove: (n: DiffNote) => void; resolve: (n: DiffNote) => void };
/** Opening, putting away and saving the note being written: the same from render to render. */
type Editor = { setEditing: (e: Editing | undefined) => void; save: (body: string) => void };

/** Whether the note being written is on this line: a new one, or one of its notes. */
function editingOn(e: Editing | undefined, f: DiffFile, l: DiffLine, notes: DiffNote[]): Editing | undefined {
  if (!e) return undefined;
  const at = e.at && anchorOf(f, l);
  if (at && e.at!.path === at.path && e.at!.side === at.side && e.at!.line === at.line) return e;
  return e.id && notes.some((n) => n.id === e.id && noteOn(n, f, l)) ? e : undefined;
}

const statusKey = { added: "changes.added", deleted: "changes.deleted", renamed: "changes.renamed", modified: undefined } as const;

/**
 * One changed file, under its directory: its name and counts (the whole path on hover), and opened, its hunks with each
 * line's numbers and notes.
 */
const FileDiff = memo(function FileDiff({ f, open, focused, toggle, notes, actions, editor, editing }: {
  f: DiffFile; open: boolean; focused: boolean; toggle: (path: string) => void; notes: DiffNote[]; actions: NoteActions; editor: Editor; editing: Editing | undefined;
}) {
  const { t } = useTranslation("session");
  const count = notes.filter((n) => !n.stale).length;
  // A very large file: its first lines, the rest on a click; all of it where a note is, so none is hidden (工单 #291 #28).
  const [all, setAll] = useState(false);
  const total = f.hunks.reduce((n, h) => n + h.lines.length, 0);
  const cut = !all && notes.length === 0 && total > linesAtFirst;
  let left = cut ? linesAtFirst : Infinity;
  const label = f.status === "renamed" ? `${f.oldPath} → ${splitPath(f.newPath).name}` : splitPath(f.path).name;
  return (
    <div className={`chg-file ${focused ? "focused" : ""}`} role="group" aria-label={f.path} data-path={f.path}>
      <button className="chg-fh" aria-expanded={open} disabled={f.binary} onClick={() => toggle(f.path)}>
        <Icon name={open ? "chevD" : "chevR"} className="sm" />
        <span className="chg-path" title={f.status === "renamed" ? `${f.oldPath} → ${f.newPath}` : f.path}>{label}</span>
        {f.status !== "modified" && <span className="chip">{t(statusKey[f.status])}</span>}
        {count > 0 && <span className="chip chg-count">{t("changes.noteCount", { count })}</span>}
        <span className="chg-gap" />
        {f.binary ? <span className="dim">{t("changes.binary")}</span> : (
          <span className="chg-n"><span className="chg-plus">+{f.adds}</span> <span className="chg-minus">−{f.dels}</span></span>
        )}
      </button>
      {open && (
        <div className="chg-body">
          {f.hunks.length === 0 && <div className="chg-hunk dim">{t("changes.noLines")}</div>}
          {f.hunks.map((h, i) => {
            if (left <= 0) return null;
            const lines = h.lines.length > left ? h.lines.slice(0, left) : h.lines;
            left -= lines.length;
            return (
              <div key={i}>
                <div className="chg-hunk">{h.header}</div>
                {lines.map((l, j) => (
                  <Line key={j} f={f} l={l} notes={notes} actions={actions} editor={editor} editing={editingOn(editing, f, l, notes)} />
                ))}
              </div>
            );
          })}
          {cut && (
            <button type="button" className="btn sm chg-all" onClick={() => setAll(true)}>
              {t("changes.showAllLines", { count: total - linesAtFirst })}
            </button>
          )}
        </div>
      )}
    </div>
  );
});

const sign: Record<DiffLine["kind"], string> = { add: "+", del: "−", ctx: " ", meta: " " };

/** A line of a file, drawn again only when it, its notes or the note being written on it change (工单 #291 #28). */
const Line = memo(function Line({ f, l, notes, actions, editor, editing: e }: { f: DiffFile; l: DiffLine; notes: DiffNote[]; actions: NoteActions; editor: Editor; editing: Editing | undefined }) {
  const { t } = useTranslation("session");
  const at = anchorOf(f, l);
  const here = useMemo(() => notes.filter((n) => noteOn(n, f, l)), [notes, f, l]);
  const adding = at !== undefined && e?.at !== undefined && e.at.path === at.path && e.at.side === at.side && e.at.line === at.line;
  return (
    <>
      <div className={`chg-l ${l.kind}`}>
        <span className="chg-no">{l.oldNo ?? ""}</span>
        <span className="chg-no">{l.newNo ?? ""}</span>
        {at ? (
          <button className="chg-add" aria-label={t("changes.addNote", { line: at.line })} title={t("changes.addNote", { line: at.line })} onClick={() => editor.setEditing({ at, body: "" })}>
            <Icon name="plus" className="sm" />
          </button>
        ) : <span />}
        <span className={`chg-t ${l.kind === "meta" ? "dim" : ""}`}><span className="chg-sign">{sign[l.kind]}</span>{l.text}</span>
      </div>
      {here.map((n) => <NoteCard key={n.id} n={n} actions={actions} editor={editor} editing={e} />)}
      {adding && <NoteEditor editor={editor} editing={e} />}
    </>
  );
});

/** A note: its text and what can be done with it; resolved, it folds to one line, open again with a click. */
function NoteCard({ n, place, actions, editor, editing }: { n: DiffNote; place?: string; actions: NoteActions; editor: Editor; editing: Editing | undefined }) {
  const { t } = useTranslation("session");
  const [unfold, setUnfold] = useState(false);
  if (editing?.id === n.id) return <NoteEditor editor={editor} editing={editing} />;
  const folded = n.resolved && !unfold;
  return (
    <div className={`chg-note ${n.resolved ? "done" : ""} ${n.stale ? "stale" : ""}`} role="note" aria-label={t("changes.noteLabel", { line: n.line })}>
      {place && (
        <div className="chg-note-at">
          <span className="mono">{place}</span>
          <span className="mono dim chg-quote">{n.text}</span>
        </div>
      )}
      <div className="chg-note-row">
        {folded ? (
          <button className="link plain chg-note-fold" onClick={() => setUnfold(true)}>
            <Icon name="check" className="sm" /> {n.body.split("\n")[0]}
          </button>
        ) : (
          <div className="chg-note-b sel-text">{n.body}</div>
        )}
        {n.stale && <span className="chip chg-stale-chip">{t("changes.stale")}</span>}
        <span className="chg-note-acts">
          <button className="btn sm" aria-pressed={n.resolved} onClick={() => (actions.resolve(n), setUnfold(false))}>
            {n.resolved && <Icon name="check" className="sm" />}
            {t("changes.resolved")}
          </button>
          {!folded && <button className="tb" title={t("changes.edit")} aria-label={t("changes.edit")} onClick={() => actions.edit(n)}><Icon name="edit" /></button>}
          <button className="tb" title={t("changes.delete")} aria-label={t("changes.delete")} onClick={() => actions.remove(n)}><Icon name="x" /></button>
        </span>
      </div>
    </div>
  );
}

/** The note being written: several lines; ⌘/Ctrl+↩ saves, Esc puts it away. */
function NoteEditor({ editor, editing: e }: { editor: Editor; editing: Editing | undefined }) {
  const { t } = useTranslation("session");
  // What is typed is the editor's own until saved: a key press draws this, not the diff (工单 #291 #28).
  const [body, setBody] = useState(() => (e ? draftText(e) : ""));
  if (!e) return null;
  const keys = (k: KeyboardEvent<HTMLTextAreaElement>) => {
    if (k.key === "Enter" && (k.metaKey || k.ctrlKey)) (k.preventDefault(), editor.save(body));
    else if (k.key === "Escape") (k.preventDefault(), k.stopPropagation(), editor.setEditing(undefined));
  };
  return (
    <div className="chg-note editing">
      <textarea
        className="field chg-text"
        aria-label={t("changes.noteText")}
        placeholder={t("changes.notePlaceholder")}
        autoFocus
        rows={3}
        value={body}
        onChange={(x) => (setBody(x.target.value), e && keepTyped(e, x.target.value))}
        onKeyDown={keys}
      />
      <div className="chg-note-acts">
        <button className="btn sm" onClick={() => editor.setEditing(undefined)}>{t("changes.cancel")}</button>
        <button className="btn sm primary" disabled={body.trim() === ""} onClick={() => editor.save(body)}>{t("changes.save")}</button>
      </div>
    </div>
  );
}

import { createContext, useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { Workspace } from "@aide/proto/identity";
import { SessionStatus, type DiffStat, type Session } from "@aide/proto/session";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import {
  anchorOf,
  fileNamed,
  groupByDir,
  loadNotes,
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
  type NoteSide,
} from "../diffNotes";
import { desktopOutbox } from "./outbox";
import "./changes.css";

/** base..head: the snapshot the pages are of; a page of another is not joined to them. */
type Loaded = { text: string; files: DiffFile[]; truncated: boolean; next: bigint; stat?: DiffStat; base: string; head: string };
type Anchor = { path: string; side: NoteSide; line: number; text: string };
/** The one note being written: a new one on a line, or an existing one edited. */
type Editing = { id?: string; at?: Anchor; body: string };

/** Opens the changes at a file a reply names (工单 #248: a deliverable's tag); none where there are no changes to open. */
export const OpenInChanges = createContext<((path: string) => void) | undefined>(undefined);

/** A file to show, as a deliverable's tag asked: n tells one ask from the next of the same path. */
export type ChangesFocus = { path: string; n: number };

/** Files open at first: all of a small diff, and any with notes. */
const openAtFirst = 6;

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
  // Directories folded by the owner; the file asked for, shown, and the one asked for that is not among them.
  const [folded, setFolded] = useState<Set<string>>(new Set());
  const [focused, setFocused] = useState("");
  const [missing, setMissing] = useState("");
  const asked = useRef(0);
  const seq = useRef(0);
  const loaded = useRef(false);

  useEffect(() => saveNotes(s.sessionId, notes), [s.sessionId, notes]);

  const take = useCallback((d: Loaded) => {
    setData(d);
    setError("");
    setNotes((n) => reanchor(n, d.files, !d.truncated));
    if (!loaded.current) {
      loaded.current = true;
      const noted = new Set(loadNotes(s.sessionId).map((n) => n.path));
      setShown(new Set(d.files.filter((f) => !f.binary && (d.files.length <= openAtFirst || noted.has(f.path) || noted.has(f.oldPath))).map((f) => f.path)));
    }
  }, [s.sessionId]);

  const load = useCallback(() => {
    if (inPlace) return;
    const mine = ++seq.current;
    setBusy(true);
    local.getDiff({ sessionId: s.sessionId }).then(
      (r) => mine === seq.current && take({ text: r.diff, files: parseDiff(r.diff), truncated: r.truncated, next: r.nextOffset, stat: r.stat, base: r.baseCommit, head: r.headCommit }),
      (e) => mine === seq.current && setError(errorText(e)),
    ).finally(() => mine === seq.current && setBusy(false));
  }, [s.sessionId, inPlace, take]);

  // Read again as a turn ends: the diff is the last turn's snapshot.
  useEffect(load, [load, s.status, s.progress?.turnCount]);

  const more = () => {
    if (!data) return;
    const mine = ++seq.current;
    setBusy(true);
    local.getDiff({ sessionId: s.sessionId, offset: data.next }).then(
      (r) => {
        if (mine !== seq.current) return;
        // A turn ended since the first page: the offset is into another diff, so read the new one from its start.
        if (r.baseCommit !== data.base || r.headCommit !== data.head) return load();
        const text = data.text + r.diff;
        take({ ...data, text, files: parseDiff(text), truncated: r.truncated, next: r.nextOffset });
      },
      (e) => mine === seq.current && st.show(errorText(e)),
    ).finally(() => mine === seq.current && setBusy(false));
  };

  // A deliverable's tag asked for a file: open it and its directory, and bring it into sight; or say it is not here.
  useEffect(() => {
    if (!focus || focus.n === asked.current || (!data && !inPlace && error === "")) return;
    asked.current = focus.n;
    const f = data && fileNamed(data.files, focus.path);
    setMissing(f ? "" : focus.path);
    setFocused(f ? f.path : "");
    if (!f) return;
    setShown((x) => new Set(x).add(f.path));
    setFolded((x) => {
      const y = new Set(x);
      y.delete(splitPath(f.path).dir);
      return y;
    });
  }, [focus, data, inPlace, error]);
  useEffect(() => {
    if (focused !== "") document.querySelector(`.chg-file[data-path="${CSS.escape(focused)}"]`)?.scrollIntoView({ block: "start" });
  }, [focused]);
  const groups = useMemo(() => (data ? groupByDir(data.files) : []), [data]);

  const open = openNotes(notes);
  const stale = notes.filter((n) => n.stale);
  // As the message box: only a session the owner started takes the owner's messages, and not once archived; while a
  // turn runs, the message joins it or runs next, as the agent takes it.
  const why = s.createdBy !== "owner" ? t("changes.notYours") : s.status === SessionStatus.ARCHIVED ? t("changes.archived") : "";
  const running = [SessionStatus.QUEUED, SessionStatus.PREPARING, SessionStatus.RUNNING, SessionStatus.WAITING_INPUT].includes(s.status);
  const where = (n: DiffNote) => t(n.stale ? "changes.whereStale" : "changes.where", { path: n.path, line: n.line, side: t(n.side === "new" ? "changes.sideNew" : "changes.sideOld") });
  const send = () => {
    if (open.length === 0 || why !== "") return;
    desktopOutbox().enqueue(s.sessionId, notesMessage(notes, t("changes.intro", { count: open.length }), where), [], s.progress?.lastEventSeq);
    st.show(t("changes.sent", { count: open.length }));
  };

  const save = () => {
    if (!editing) return;
    const body = editing.body.trim();
    if (body === "") return setEditing(undefined);
    const { id, at } = editing;
    if (id) setNotes((ns) => ns.map((n) => (n.id === id ? { ...n, body } : n)));
    else if (at) setNotes((ns) => [...ns, { id: crypto.randomUUID(), ...at, body, resolved: false, stale: false, at: Date.now() }]);
    setEditing(undefined);
  };
  const actions: NoteActions = {
    edit: (n) => setEditing({ id: n.id, body: n.body }),
    remove: (n) => setNotes((ns) => ns.filter((x) => x.id !== n.id)),
    resolve: (n) => setNotes((ns) => ns.map((x) => (x.id === n.id ? { ...x, resolved: !x.resolved } : x))),
  };
  const editor = { editing, setEditing, save };

  const stat = data?.stat;
  return (
    <section className="chg" aria-label={t("changes.label")}>
      <div className="chg-bar">
        <b>{t("changes.label")}</b>
        {stat && stat.filesChanged > 0 && (
          <span className="dim">
            {t("changes.stat", { files: stat.filesChanged })} <span className="chg-plus">+{stat.insertions}</span> <span className="chg-minus">−{stat.deletions}</span>
          </span>
        )}
        {!inPlace && (
          <button className="tb" title={t("changes.refresh")} aria-label={t("changes.refresh")} disabled={busy} onClick={load}>
            {busy ? <span className="mini-spin" /> : <Icon name="retry" />}
          </button>
        )}
        <span className="chg-gap" />
        {why !== "" ? (
          <span className="dim chg-why">{why}</span>
        ) : (
          running && open.length > 0 && <span className="dim chg-why">{t("changes.running")}</span>
        )}
        <button className="btn sm primary" disabled={open.length === 0 || why !== ""} title={open.length === 0 ? t("changes.sendNone") : undefined} onClick={send}>
          {t("changes.send", { count: open.length })}
        </button>
      </div>
      <div className="chg-scroll">
        {inPlace ? (
          <p className="chg-empty">{t("changes.inPlace")}</p>
        ) : error !== "" ? (
          <p className="chg-empty" role="alert">{error}</p>
        ) : !data ? (
          <p className="chg-empty">{t("changes.loading")}</p>
        ) : data.base === "" ? (
          <p className="chg-empty">{t("changes.noBase")}</p>
        ) : data.files.length === 0 ? (
          <p className="chg-empty">{t(running ? "changes.noneYetRunning" : "changes.none")}</p>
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
              <NoteCard key={n.id} n={n} place={where(n).replace(/^- /, "")} actions={actions} editor={editor} />
            ))}
          </div>
        )}
        {groups.map((g) => {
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
                  toggle={() => setShown((x) => {
                    const y = new Set(x);
                    if (!y.delete(f.path)) y.add(f.path);
                    return y;
                  })}
                  notes={notes.filter((n) => n.path === f.path || n.path === f.oldPath)}
                  actions={actions}
                  editor={editor}
                />
              ))}
            </div>
          );
        })}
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
type Editor = { editing: Editing | undefined; setEditing: (e: Editing | undefined) => void; save: () => void };

const statusKey = { added: "changes.added", deleted: "changes.deleted", renamed: "changes.renamed", modified: undefined } as const;

/**
 * One changed file, under its directory: its name and counts (the whole path on hover), and opened, its hunks with each
 * line's numbers and notes.
 */
function FileDiff({ f, open, focused, toggle, notes, actions, editor }: { f: DiffFile; open: boolean; focused: boolean; toggle: () => void; notes: DiffNote[]; actions: NoteActions; editor: Editor }) {
  const { t } = useTranslation("session");
  const count = notes.filter((n) => !n.stale).length;
  const label = f.status === "renamed" ? `${f.oldPath} → ${splitPath(f.newPath).name}` : splitPath(f.path).name;
  return (
    <div className={`chg-file ${focused ? "focused" : ""}`} role="group" aria-label={f.path} data-path={f.path}>
      <button className="chg-fh" aria-expanded={open} disabled={f.binary} onClick={toggle}>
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
          {f.hunks.map((h, i) => (
            <div key={i}>
              <div className="chg-hunk">{h.header}</div>
              {h.lines.map((l, j) => (
                <Line key={j} f={f} l={l} notes={notes} actions={actions} editor={editor} />
              ))}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

const sign: Record<DiffLine["kind"], string> = { add: "+", del: "−", ctx: " ", meta: " " };

function Line({ f, l, notes, actions, editor }: { f: DiffFile; l: DiffLine; notes: DiffNote[]; actions: NoteActions; editor: Editor }) {
  const { t } = useTranslation("session");
  const at = anchorOf(f, l);
  const here = useMemo(() => notes.filter((n) => noteOn(n, f, l)), [notes, f, l]);
  const e = editor.editing;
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
      {here.map((n) => <NoteCard key={n.id} n={n} actions={actions} editor={editor} />)}
      {adding && <NoteEditor editor={editor} />}
    </>
  );
}

/** A note: its text and what can be done with it; resolved, it folds to one line, open again with a click. */
function NoteCard({ n, place, actions, editor }: { n: DiffNote; place?: string; actions: NoteActions; editor: Editor }) {
  const { t } = useTranslation("session");
  const [unfold, setUnfold] = useState(false);
  if (editor.editing?.id === n.id) return <NoteEditor editor={editor} />;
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
function NoteEditor({ editor }: { editor: Editor }) {
  const { t } = useTranslation("session");
  const e = editor.editing;
  if (!e) return null;
  const keys = (k: KeyboardEvent<HTMLTextAreaElement>) => {
    if (k.key === "Enter" && (k.metaKey || k.ctrlKey)) (k.preventDefault(), editor.save());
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
        value={e.body}
        onChange={(x) => editor.setEditing({ ...e, body: x.target.value })}
        onKeyDown={keys}
      />
      <div className="chg-note-acts">
        <button className="btn sm" onClick={() => editor.setEditing(undefined)}>{t("changes.cancel")}</button>
        <button className="btn sm primary" disabled={e.body.trim() === ""} onClick={editor.save}>{t("changes.save")}</button>
      </div>
    </div>
  );
}

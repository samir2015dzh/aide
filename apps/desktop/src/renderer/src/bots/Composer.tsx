import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ClipboardEvent, type Dispatch, type FormEvent, type ReactNode, type SetStateAction } from "react";
import { useTranslation } from "react-i18next";
import {
  admitAttachments, attachmentKind, attachmentNote, attachmentNotes, freshFiles, longPaste, pasteAttaches, pastedAsText, pastedFileName, pastedType, sizeText, withPasted, type AttachmentKind,
} from "@aide/core";
import { PopMenu, Slot } from "../components";
import { Icon } from "../icons";
import { dropDraftFiles, readDraft, readDraftFiles, settleSent, writeDraft, writeDraftFiles } from "../session/drafts";

// The box to write in (工单 #92, after Claude's input box; one for a session's page, a bot's page, a personal agent's
// conversation and a room): a rounded box with the line to write in, + at its foot on the left for what goes with the
// message (images, files, audio — 工单 #91 — and the page's own items), the microphone and the send button on the
// right; under it, on the right, the choices the message goes with (project, model and effort, mode) and, on the left,
// what became of the last message (工单 #61): sending, sent, and why not, never somewhere else. Typing / opens the
// page's commands when it has some (the placeholder says so only then).

export type ComposerState = { kind: "idle" } | { kind: "sending" } | { kind: "done"; text: string } | { kind: "error"; text: string; retry?: () => void; retryLabel?: string };

export type PlusItem = { id: string; label: string; icon?: string; run: () => void; disabled?: boolean };

/** A command typed after /: its name (what is typed) and what it does. */
export type SlashCommand = { id: string; name: string; label: string; run: () => void };

/** A file about to go with the message; pasted: the words it was made of, when it is a long paste (工单 #182). */
export type Draft = { id: string; file: File; kind: AttachmentKind; url?: string; pasted?: string };

/** The files about to go with a message (useAttachments): the page sends them and clears them once sent. */
export type Attachments = {
  files: Draft[];
  add: (files: File[]) => void;
  /** Words pasted at once that go as a text file (工单 #182): the same words pasted again go once. */
  addText: (text: string) => void;
  remove: (id: string) => void;
  /**
   * ids: only these (the ones a message took), so files added while it went stay (工单 #291 #8); from: the conversation
   * the message went from, when the box may show another by now (工单 #297 #14).
   */
  clear: (ids?: readonly string[], from?: string) => void;
  /** Why some were not added, in words naming their kind (shown in the box until the next change). */
  refused: string[];
  /** Why none can go with a message here (useAttachments); "" when they can. */
  blocked: string;
};

/**
 * The words being written to a conversation (工单 #291 #7), kept by its key while the owner looks elsewhere and
 * back when they return; a new key (another conversation in the same box) shows that one's. settle(key, sent): a send
 * from that conversation went, taken from its words wherever they are now (settleSent, 工单 #297 #7 #14 #15).
 */
export function useComposerDraft(key: string): [string, Dispatch<SetStateAction<string>>, (key: string, sent: string) => void] {
  const [box, setBox] = useState(() => ({ key, text: readDraft(key) }));
  let cur = box;
  if (box.key !== key) {
    cur = { key, text: readDraft(key) };
    setBox(cur);
  }
  const now = useRef(cur);
  now.current = cur;
  // Kept as it is set, under the key it was written for, even when the key changes in the same update; written at
  // once too, as a box that goes away in that update (a send that opens another conversation) never runs it.
  const set = useCallback<Dispatch<SetStateAction<string>>>((v) => {
    const at = now.current;
    writeDraft(at.key, typeof v === "function" ? v(at.text) : v);
    setBox((b) => {
      const text = typeof v === "function" ? v(b.text) : v;
      if (text !== b.text) writeDraft(b.key, text);
      return text === b.text ? b : { ...b, text };
    });
  }, []);
  const settle = useCallback((key: string, sent: string) => settleSent(key, sent, now.current.key, set), [set]);
  return [cur.text, set, settle];
}

/**
 * key: the conversation they go to, kept in memory under it while the box is gone (工单 #291 #7); none, the box's own.
 * blocked: why the conversation can't be sent any now (工单 #315): said in the box when one is picked, pasted or dropped,
 * and none is taken; "" when it can.
 */
export function useAttachments(key?: string, blocked = ""): Attachments {
  const [box, setBox] = useState<{ key?: string; files: Draft[] }>(() => ({ key, files: key ? readDraftFiles<Draft>(key) : [] }));
  let cur = box;
  if (box.key !== key) {
    cur = { key, files: key ? readDraftFiles<Draft>(key) : [] };
    setBox(cur);
  }
  const files = cur.files;
  const [refused, setRefused] = useState<string[]>([]);
  useEffect(() => setRefused([]), [blocked]);
  const live = useRef(files);
  live.current = files;
  const setFiles = useCallback((f: (x: Draft[]) => Draft[]) => {
    setBox((b) => {
      const next = f(b.files);
      if (b.key) writeDraftFiles(b.key, next);
      return { ...b, files: next };
    });
  }, []);
  // Kept ones keep their previews for when the conversation is back (工单 #291 #7).
  const keyed = key !== undefined;
  useEffect(() => () => void (!keyed && live.current.forEach((d) => d.url && URL.revokeObjectURL(d.url))), [keyed]);
  const add = useCallback((more: File[]) => {
    if (blocked) return setRefused([blocked]);
    const pending = (fs: File[]) => fs.map((file) => ({ file, name: file.name || "file", type: file.type, size: file.size }));
    // The same file pasted or dropped twice goes once (工单 #143).
    const have = pending(live.current.map((d) => d.file));
    const { take, refused } = admitAttachments(have, freshFiles(have, pending(more)));
    const drafts = take.map(({ file }) => {
      const kind = attachmentKind({ name: file.name, type: file.type });
      return { id: crypto.randomUUID(), file, kind, url: kind === "image" ? URL.createObjectURL(file) : undefined };
    });
    live.current = [...live.current, ...drafts];
    setFiles((x) => [...x, ...drafts]);
    setRefused(refused);
  }, [setFiles, blocked]);
  // Its own name for each paste (pasted-text.txt, pasted-text-2.txt…), so two pastes of the same size both go.
  const addText = useCallback((text: string) => {
    const name = pastedFileName(live.current.map((d) => ({ name: d.file.name, pasted: d.pasted })), text);
    if (name === null) return;
    const file = new File([text], name, { type: pastedType });
    const have = live.current.map((d) => ({ name: d.file.name, type: d.file.type, size: d.file.size }));
    const { take, refused } = admitAttachments(have, [{ name, type: pastedType, size: file.size }]);
    const drafts: Draft[] = take.map(() => ({ id: crypto.randomUUID(), file, kind: "file", pasted: text }));
    live.current = [...live.current, ...drafts];
    setFiles((x) => [...x, ...drafts]);
    setRefused(refused);
  }, [setFiles]);
  const remove = useCallback((id: string) => {
    setFiles((x) => {
      const gone = x.find((d) => d.id === id);
      if (gone?.url) URL.revokeObjectURL(gone.url);
      return x.filter((d) => d.id !== id);
    });
    setRefused([]);
  }, [setFiles]);
  const keyNow = useRef(key);
  keyNow.current = key;
  const clear = useCallback((ids?: readonly string[], from?: string) => {
    if (ids && from !== undefined && from !== keyNow.current) {
      dropDraftFiles<Draft>(from, ids, (d) => d.url && URL.revokeObjectURL(d.url));
      return;
    }
    const which = ids ? new Set(ids) : undefined;
    const gone = which ? live.current.filter((d) => which.has(d.id)) : live.current;
    gone.forEach((d) => d.url && URL.revokeObjectURL(d.url));
    // At once too: a box that goes away in this update never runs setFiles (工单 #291 #7).
    if (keyNow.current) writeDraftFiles(keyNow.current, which ? live.current.filter((d) => !which.has(d.id)) : []);
    setFiles((x) => (which ? x.filter((d) => !which.has(d.id)) : []));
    setRefused([]);
  }, [setFiles]);
  return { files, add, addText, remove, clear, refused, blocked };
}

/** The files as a message carries them (aide.session.v1.Attachment). */
export async function attachmentsOf(files: Draft[]): Promise<{ name: string; mediaType: string; data: Uint8Array }[]> {
  return Promise.all(files.map(async (d) => ({ name: d.file.name || "file", mediaType: d.file.type, data: new Uint8Array(await d.file.arrayBuffer()) })));
}

/** How this computer turns speech into text in a text field: macOS's dictation, Windows' voice typing (Win+H), or none. */
const dictation: "mac" | "win" | "" = window.aide?.platform === "darwin" ? "mac" : window.aide?.platform === "win32" ? "win" : "";

export function Composer({
  value, onChange, onSend, placeholder, ariaLabel, to, state, disabled = false, readOnly = false, canSend = true, why, way, run, chips, telemetry, plus, mentions, sendLabel, attach, images = true, commands,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  /** "Message <bot>": the placeholder, unless the page has commands (then it is the box's name). */
  placeholder: string;
  /** Accessible name for the input when it differs from the current placeholder. */
  ariaLabel?: string;
  /** The other computer it goes to, said in the placeholder; none on this one. */
  to?: string;
  state: ComposerState;
  disabled?: boolean;
  /** Held while it sends: the box keeps the focus and its words, but takes no typing (工单 #291 #44). */
  readOnly?: boolean;
  /** Extra gate on sending when the input stays editable (e.g. DSH bridge offline). */
  canSend?: boolean;
  /** A line over the box: why it can't send, or what the next message does (a new conversation…). */
  why?: { text: string; tone?: "warn" | "quiet"; action?: { label: string; run: () => void } };
  /** While a turn runs: into it, or the next one (session/SendWay.tsx, 工单 #302); joined to the send button. */
  way?: ReactNode;
  /** While a turn runs: what is said of it (its time) and the way to stop it, in the box, under the light along its edge. */
  run?: ReactNode;
  /** The choices the message goes with: one pill (ParamPill), after the project where it is chosen. */
  chips?: ReactNode;
  /** Live context window, tok/s throughput, and remaining plan quota telemetry under the box. */
  telemetry?: ReactNode;
  plus?: PlusItem[];
  /** Rooms: whom it wakes, above the line. */
  mentions?: ReactNode;
  sendLabel?: string;
  /** Files can go with the message: + offers images, files and audio; they can be pasted and dropped too. */
  attach?: Attachments;
  /** Whether the agent takes images (AgentCapabilities.images): one that does not gets each as a file, said under the box before it is sent (工单 #240). */
  images?: boolean;
  /** What typing / offers. */
  commands?: SlashCommand[];
}) {
  const { t } = useTranslation("common");
  const area = useRef<HTMLTextAreaElement>(null);
  // The + menu, under (or over) its button while open: the app's one menu (工单 #291 #47: Esc closes it).
  const [menu, setMenu] = useState<{ anchor: HTMLElement; keyboard: boolean } | null>(null);
  const [over, setOver] = useState(false);
  const [hint, setHint] = useState("");
  const plusRef = useRef<HTMLDivElement>(null);
  const pick = useRef<Record<AttachmentKind, HTMLInputElement | null>>({ image: null, audio: null, file: null });
  const busy = state.kind === "sending";
  const files = attach?.files ?? [];
  const can = canSend && !disabled && !busy && (value.trim() !== "" || files.length > 0);
  // How the agent will get what is attached, when that is not what the owner might think (工单 #240).
  const notes = state.kind === "idle" ? attachmentNotes(files.map((d) => ({ name: d.file.name, type: d.file.type, size: d.file.size })), images) : [];
  // The commands what is typed so far names (/ and the start of one, nothing after it).
  const slash = /^\/(\S*)$/.exec(value);
  const shown = useMemo(
    () => (slash && commands ? commands.filter((c) => c.name.startsWith(slash[1].toLowerCase()) || c.label.toLowerCase().includes(slash[1].toLowerCase())) : []),
    [slash?.[1], commands], // eslint-disable-line react-hooks/exhaustive-deps
  );
  const [chosen, setChosen] = useState(0);
  useEffect(() => setChosen(0), [shown.length]);
  // The line grows with what is written, up to a few lines, then scrolls.
  useLayoutEffect(() => {
    const el = area.current;
    if (!el) return;
    el.style.height = "0px";
    el.style.height = `${Math.min(el.scrollHeight, 200)}px`;
  }, [value]);
  const closeMenu = useCallback(() => setMenu(null), []);
  const submit = (e?: FormEvent) => {
    e?.preventDefault();
    if (can) onSend();
  };
  const runCommand = (c: SlashCommand) => {
    onChange("");
    c.run();
    area.current?.focus();
  };
  const listen = () => {
    area.current?.focus();
    if (dictation === "mac") window.aide?.startDictation();
    setHint(t(dictation === "mac" ? "composer.dictationMac" : "composer.dictationWin"));
  };
  // A paste attaches a screenshot, a picture or files copied; words copied with a picture of them (a spreadsheet's
  // cells) paste as the words (工单 #143).
  // Words of more than 5000 characters pasted at once go as a text file (工单 #182).
  const paste = (e: ClipboardEvent) => {
    if (!attach) return;
    const fs = [...e.clipboardData.files];
    const text = e.clipboardData.getData("text/plain");
    if (pasteAttaches(text, fs.length, fs.map((f) => window.aide?.pathForFile(f) ?? ""))) {
      e.preventDefault();
      attach.add(fs);
    } else if (longPaste(text) && !attach.blocked) {
      e.preventDefault();
      attach.addText(text);
    }
  };
  // A long paste put back as words, at the end of what is written (工单 #182).
  const asText = (d: Draft) => {
    if (d.pasted === undefined) return;
    attach?.remove(d.id);
    onChange(withPasted(value, d.pasted));
    area.current?.focus();
  };
  // Files dragged anywhere over the window come to this box (工单 #143): it says it takes them while they are over,
  // and takes them where they are let go.
  const take = useRef<((fs: File[]) => void) | null>(null);
  take.current = attach && !disabled ? (fs) => (attach.add(fs), area.current?.focus()) : null;
  useEffect(() => {
    const files = (e: DragEvent) => !!take.current && !!e.dataTransfer?.types.includes("Files");
    const over = (e: DragEvent) => {
      if (!files(e)) return;
      e.preventDefault();
      setOver(true);
    };
    const leave = (e: DragEvent) => e.relatedTarget === null && setOver(false);
    const drop = (e: DragEvent) => {
      setOver(false);
      if (!files(e) || !e.dataTransfer?.files.length) return;
      e.preventDefault();
      take.current?.([...e.dataTransfer.files]);
    };
    window.addEventListener("dragover", over);
    window.addEventListener("dragleave", leave);
    window.addEventListener("drop", drop);
    return () => {
      window.removeEventListener("dragover", over);
      window.removeEventListener("dragleave", leave);
      window.removeEventListener("drop", drop);
    };
  }, []);
  const items: PlusItem[] = [
    ...(attach
      ? (["image", "file", "audio"] as const).map((k) => ({ id: `attach-${k}`, label: t(`composer.attach.${k}`), icon: k === "image" ? "image" : k === "audio" ? "audio" : "doc", run: () => (attach.blocked ? attach.add([]) : pick.current[k]?.click()) }))
      : []),
    ...(plus ?? []),
    // The microphone gives way to what is written, and is here meanwhile.
    ...(dictation && value !== "" ? [{ id: "dictate", label: t("composer.dictate"), icon: "mic" as const, run: listen, disabled }] : []),
  ];
  const what = commands?.length ? t("composer.slashPlaceholder") : placeholder;
  const placeholderText = to ? t("composer.goesTo", { name: to, what }) : what;
  return (
    <form className="composer" onSubmit={submit} aria-busy={busy}>
      {why && (
        <div className={`composer-why ${why.tone ?? ""}`} role="note">
          <span>{why.text}</span>
          {why.action && <button type="button" className="link" onClick={why.action.run}>{why.action.label}</button>}
        </div>
      )}
      <div className={`composer-box ${disabled ? "off" : ""} ${over ? "over" : ""}`}>
        <span className={`composer-edge ${run ? "on" : ""}`} aria-hidden="true" />
        {over && (
          <div className="composer-drop" aria-hidden="true">
            <b>{t("composer.dropTitle")}</b>
            <span>{t("composer.dropHint")}</span>
          </div>
        )}
        {shown.length > 0 && (
          <div className="vmenu composer-cmds" role="listbox" aria-label={t("composer.commands")}>
            {shown.map((c, i) => (
              <button key={c.id} type="button" role="option" aria-selected={i === chosen} className={`mi ${i === chosen ? "on" : ""}`} onMouseDown={(e) => e.preventDefault()} onClick={() => runCommand(c)}>
                <b>/{c.name}</b>
                <span>{c.label}</span>
              </button>
            ))}
          </div>
        )}
        {mentions && <div className="composer-chips">{mentions}</div>}
        {files.length > 0 && <AttachedFiles attach={attach!} images={images} asText={asText} />}
        <textarea
          ref={area}
          className="composer-in"
          rows={1}
          value={value}
          placeholder={placeholderText}
          aria-label={ariaLabel ?? placeholder}
          disabled={disabled}
          readOnly={readOnly}
          aria-disabled={readOnly || undefined}
          onChange={(e) => (onChange(e.target.value), hint && setHint(""))}
          onPaste={paste}
          onKeyDown={(e) => {
            if (shown.length > 0) {
              if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                e.preventDefault();
                setChosen((chosen + (e.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length);
                return;
              }
              if ((e.key === "Enter" || e.key === "Tab") && !e.nativeEvent.isComposing) {
                e.preventDefault();
                runCommand(shown[chosen]);
                return;
              }
              if (e.key === "Escape") {
                e.preventDefault();
                onChange("");
                return;
              }
            }
            // Return sends, Shift-Return is a new line; never while an input method is composing.
            if (e.key === "Enter" && !e.shiftKey && !e.altKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              submit();
            }
          }}
        />
        <div className="composer-bar">
          {items.length > 0 && (
            <div className="composer-plus" ref={plusRef}>
              <button
                type="button"
                className="composer-round"
                aria-label={t("composer.more")}
                title={t("composer.more")}
                aria-haspopup="menu"
                aria-expanded={!!menu}
                onClick={(e) => setMenu(menu ? null : { anchor: e.currentTarget, keyboard: e.detail === 0 })}
                disabled={disabled}
              >
                <Icon name="plus" />
              </button>
              {menu && <PopMenu label={t("composer.more")} items={items} anchor={menu.anchor} keyboard={menu.keyboard} onClose={closeMenu} />}
            </div>
          )}
          {attach &&
            (["image", "file", "audio"] as const).map((k) => (
              <input
                key={k}
                ref={(el) => void (pick.current[k] = el)}
                type="file"
                multiple
                hidden
                accept={k === "image" ? "image/*" : k === "audio" ? "audio/*" : undefined}
                data-attach={k}
                onChange={(e) => (attach.add([...(e.target.files ?? [])]), (e.target.value = ""))}
              />
            ))}
          {chips && <div className="composer-params">{chips}</div>}
          <span className="composer-gap" />
          <div className="composer-acts">
            <Slot>{run}</Slot>
            <Slot>
              {dictation && value === "" && (
                <button type="button" className="composer-round composer-mic" aria-label={t("composer.dictate")} title={t("composer.dictate")} onClick={listen} disabled={disabled}>
                  <Icon name="mic" />
                </button>
              )}
            </Slot>
            <div className={`composer-split ${way ? "ways" : ""}`}>
              <Slot>{way}</Slot>
              <button type="submit" className="composer-round composer-send" disabled={!can} aria-label={sendLabel ?? t("composer.send")} title={sendLabel ?? t("composer.send")}>
                {busy ? <span className="busy" aria-hidden="true"><i /></span> : <Icon name="arrowUp" />}
              </button>
            </div>
          </div>
        </div>
      </div>
      <div className="composer-foot">
        {/* What became of the last message, here (工单 #61); what was not added and why (工单 #91); how to dictate; how the agent gets what is attached (工单 #240). */}
        <div className={`composer-state ${attach?.refused.length ? "error" : hint ? "idle" : state.kind}`} role={attach?.refused.length || (!hint && state.kind === "error") ? "alert" : "status"} aria-live="polite">
          {attach?.refused.length ? (
            <>
              <Icon name="alert" className="sm" />
              {attach.refused.map((r) => <span key={r}>{r}</span>)}
            </>
          ) : hint ? (
            <span>{hint}</span>
          ) : notes.length > 0 ? (
            <>
              <Icon name="info" className="sm" />
              {notes.map((n) => <span key={n}>{n}</span>)}
            </>
          ) : (
            <>
              {state.kind === "sending" && t("composer.sending")}
              {state.kind === "done" && state.text}
              {state.kind === "error" && (
                <>
                  <Icon name="alert" className="sm" />
                  <span>
                    {state.text}
                    {state.retry && (
                      <>
                        {" "}
                        <button type="button" className="link" onClick={state.retry}>{state.retryLabel ?? t("composer.retry")}</button>
                      </>
                    )}
                  </span>
                </>
              )}
            </>
          )}
        </div>
        {telemetry}
      </div>
    </form>
  );
}

/**
 * The files about to go with a message (工单 #91, #143), each with × to take it off: a picture as its thumbnail, any
 * other by name, kind and size (a long paste: how many characters, and "Insert as text" when asText is given). Also
 * New Session's (工单 #240).
 */
export function AttachedFiles({ attach, images = true, asText }: { attach: Attachments; images?: boolean; asText?: (d: Draft) => void }) {
  const { t } = useTranslation("common");
  return (
    <ul className="composer-files" aria-label={t("composer.attached")}>
      {attach.files.map((d) => {
        const note = attachmentNote({ name: d.file.name, type: d.file.type, size: d.file.size }, images);
        return (
          <li key={d.id} className={`composer-file ${d.url ? "img" : ""}`} title={[d.file.name, note].filter(Boolean).join("\n")}>
            {d.url ? <img src={d.url} alt={d.file.name} /> : <Icon name={d.kind === "audio" ? "audio" : "doc"} />}
            {!d.url && (
              <span className="composer-file-t">
                <b>{d.file.name}</b>
                {d.pasted !== undefined ? (
                  <span>
                    {t("composer.pasted", { n: d.pasted.length })}
                    {asText && pastedAsText(d.pasted) && (
                      <>
                        {" · "}
                        <button type="button" className="link composer-file-as" onClick={() => asText(d)}>{t("composer.asText")}</button>
                      </>
                    )}
                  </span>
                ) : (
                  <span>{t(`composer.attach.${d.kind}`)} · {sizeText(d.file.size)}</span>
                )}
              </span>
            )}
            <button type="button" className="composer-file-x" aria-label={t("composer.removeFile", { name: d.file.name })} title={t("composer.removeFile", { name: d.file.name })} onClick={() => attach.remove(d.id)}>
              <Icon name="x" />
            </button>
          </li>
        );
      })}
    </ul>
  );
}

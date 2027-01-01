import { useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { codingAgentTitle, sideAnswering, sideRows, type SideRow } from "@aide/core";
import type { Session } from "@aide/proto/session";
import { local } from "../api";
import { useComposerDraft } from "../bots/Composer";
import { CopyButton } from "../components";
import { Icon } from "../icons";
import { useStore } from "../store";
import { ToBottomStick, useFollowEnd } from "./FollowEnd";
import { useLiveDraft, useSessionEvents } from "./events";
import { Markdown } from "./Markdown";
import { quoteInComposer } from "./prefill";
import { ContentScope } from "./scope";

/**
 * 旁聊: short questions beside a session, answered by a copy of its conversation that can change nothing, kept on the
 * session's machine (StartSideChat) and in none of its lists. The session hears nothing of it; what is worth telling
 * it goes into its message box as a quote. Closing the panel only hides it.
 */
export function SideChat({ s, onClose }: { s: Session; onClose: () => void }) {
  const { t } = useTranslation("session");
  const [side, setSide] = useState<Session>();
  // Whether the machine has said which one there is.
  const [found, setFound] = useState<"asking" | "yes" | "failed">("asking");
  const [n, setN] = useState(0);
  useEffect(() => {
    let on = true;
    setFound("asking");
    local.getSideChat({ sessionId: s.sessionId }).then(
      (r) => on && (setSide(r.session), setFound("yes")),
      () => on && setFound("failed"),
    );
    return () => {
      on = false;
    };
  }, [s.sessionId, n]);
  const again = () => setN((x) => x + 1);
  // The question on its way, shown until the conversation has it.
  const [asked, setAsked] = useState<{ text: string; of: string; after: number }>();
  const send = async (text: string, after: number) => {
    setAsked({ text, of: side?.sessionId ?? "", after });
    try {
      if (side) await local.sendMessage({ sessionId: side.sessionId, text, clientMessageId: crypto.randomUUID() });
      else {
        const begun = (await local.startSideChat({ sessionId: s.sessionId, text, idempotencyKey: crypto.randomUUID() })).session;
        setAsked({ text, of: begun?.sessionId ?? "", after });
        setSide(begun);
      }
    } catch (e) {
      setAsked(undefined);
      again(); // begun anew from another device, or gone with its machine's copy
      throw e;
    }
  };
  const talk = { s, asked: asked?.of === (side?.sessionId ?? "") ? asked : undefined, send, again };
  return (
    <aside className="insp-col side-col" aria-label={t("side.title")}>
      <header className="side-head">
        <b>{t("side.title")}</b>
        <span>{t("side.note")}</span>
        {side && (
          // The machine lets the one there is go once the new one's first question is asked.
          <button type="button" className="tb" title={t("side.fresh")} aria-label={t("side.fresh")} onClick={() => setSide(undefined)}>
            <Icon name="plus" className="sm" />
          </button>
        )}
        <button type="button" className="tb" title={t("side.close")} aria-label={t("side.close")} onClick={onClose}>
          <Icon name="x" className="sm" />
        </button>
      </header>
      {side ? <Followed key={side.sessionId} side={side} {...talk} /> : <Talk rows={[]} busy={false} off={found === "asking"} unread={found === "failed"} {...talk} />}
      <small className="side-hint">{t("side.hint")}</small>
    </aside>
  );
}

type TalkProps = {
  s: Session;
  asked?: { text: string; after: number };
  /** Sends a question; after: how many were asked before it. */
  send: (text: string, after: number) => Promise<void>;
  again: () => void;
};

/** A side chat there is, its conversation followed as it is answered. */
function Followed({ side, ...talk }: TalkProps & { side: Session }) {
  const { events, drafting, live, failed } = useSessionEvents(side.sessionId, side.progress?.lastEventSeq ?? 0n);
  const busy = sideAnswering(events) && !failed;
  const rows = useMemo(() => sideRows(events, busy, codingAgentTitle(side.agent)), [events, busy, side.agent]);
  const draft = useLiveDraft(live);
  const stop = () => local.interruptSession({ sessionId: side.sessionId });
  return (
    <ContentScope value={side.sessionId}>
      <Talk rows={rows} busy={busy} draft={drafting ? draft : ""} stop={stop} unread={!!failed && events.length === 0} {...talk} />
    </ContentScope>
  );
}

/** What was asked and answered, and the box to ask in. off: not yet known whether there is one to go on with. */
function Talk({ s, rows, busy, draft = "", off = false, unread, asked, send, stop, again }: TalkProps & {
  rows: SideRow[]; busy: boolean; draft?: string; off?: boolean; unread: boolean; stop?: () => Promise<unknown>;
}) {
  const { t } = useTranslation("session");
  const st = useStore();
  const log = useRef<HTMLDivElement>(null);
  const follow = useFollowEnd(log, rows);
  const count = rows.filter((r) => r.kind === "user").length;
  const sending = asked && count <= asked.after ? asked.text : undefined;
  const working = busy || sending !== undefined;
  useLayoutEffect(follow.stick, [rows, draft, sending]); // eslint-disable-line react-hooks/exhaustive-deps
  const [text, setText] = useComposerDraft(`side:${s.sessionId}`);
  const box = useRef<HTMLTextAreaElement>(null);
  useEffect(() => box.current?.focus(), []);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${el.scrollHeight}px`;
  }, [text]);
  const can = !off && !working && text.trim() !== "";
  const submit = () => {
    if (!can) return;
    const words = text.trim();
    setText("");
    follow.toEnd();
    // Not sent: back in the box, unless something else is being written by now.
    send(words, count).catch((e) => (st.fail(e), setText((cur) => (cur === "" ? words : cur))));
  };
  return (
    <>
      <div className="side-log" ref={log} role="log" aria-label={t("side.log")} tabIndex={0}>
        {unread && (
          <p className="side-note" role="alert">
            {t("side.unread")} <button type="button" className="link" onClick={again}>{t("side.retry")}</button>
          </p>
        )}
        {rows.map((r) => <Row key={r.key} s={s} r={r} />)}
        {sending !== undefined && <Asked>{sending}</Asked>}
        {working && (draft !== "" ? <Markdown text={draft} streaming /> : <p className="side-note" role="status">{t("side.thinking")}</p>)}
        <ToBottomStick follow={follow} />
      </div>
      <form className="side-box" onSubmit={(e) => (e.preventDefault(), submit())}>
        <textarea
          ref={box}
          rows={1}
          value={text}
          placeholder={t("side.ask")}
          aria-label={t("side.ask")}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            // As in the session's own box: Return sends, Shift-Return is a new line.
            if (e.key !== "Enter" || e.shiftKey || e.altKey || e.nativeEvent.isComposing) return;
            e.preventDefault();
            submit();
          }}
        />
        {busy && stop ? (
          <button type="button" className="side-send" title={t("side.stop")} aria-label={t("side.stop")} onClick={() => void stop().catch(st.fail)}>
            <Icon name="stop" className="sm" />
          </button>
        ) : (
          <button type="submit" className="side-send" disabled={!can} title={t("side.send")} aria-label={t("side.send")}>
            <Icon name="arrowUp" className="sm" />
          </button>
        )}
      </form>
    </>
  );
}

const Asked = ({ children }: { children: ReactNode }) => <p className="side-asked sel-text">{children}</p>;

function Row({ s, r }: { s: Session; r: SideRow }) {
  const { t } = useTranslation("session");
  switch (r.kind) {
    case "user":
      return <Asked>{r.text}</Asked>;
    case "agent": {
      const { reply } = r;
      return (
        <>
          <Markdown text={r.text} />
          {reply !== undefined && (
            <div className="side-acts">
              {/* Only a session the owner writes to has a box for it. */}
              {s.createdBy === "owner" && <button type="button" onClick={() => quoteInComposer(s.sessionId, reply)}>{t("side.quote")}</button>}
              <CopyButton className="" icon={false} text={reply} label={t("chat.copy")} />
            </div>
          )}
        </>
      );
    }
    case "failed":
      return <p className="side-note" role="alert">{t("side.failed", { why: r.why })}</p>;
    case "stopped":
      return <p className="side-note">{t("side.stopped")}</p>;
  }
}

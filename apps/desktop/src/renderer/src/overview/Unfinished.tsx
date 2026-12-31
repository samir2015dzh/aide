import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  agoText, continueMessageId, displayTitle, interruptionDetail, interruptionResumes, interruptions, interruptionTitle, isArchivable, type Interruption,
} from "@aide/core";
import type { Session } from "@aide/proto/session";
import { Code, ConnectError } from "@connectrpc/connect";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { eachOf } from "../bulk";
import { LEAVE_MS } from "../components";
import { Glide } from "../glide";
import { Icon } from "../icons";
import { Check } from "../Picker";
import { archive } from "../Sidebar";
import { grantLabel, machineName } from "../names";
import { errorText, reasonText, useSessions, useStore, type Store } from "../store";

/** How many show before 查看全部. */
const PREVIEW = 5;

/**
 * 「未完成」 (工单 #306): every session whose last turn broke off, whatever broke it (packages/core interruptions.ts),
 * the newest first: why, and 「继续」, in the same session by the message the composer would send, one by one or several
 * at once. One leaves as its turn starts; one that could not go on says why in its row and stays. Worked out from the
 * sessions as last known, so a machine going offline takes nothing away. Not shown when there is none.
 */
export function Unfinished({ now }: { now: Date }) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const list = useRef<HTMLDivElement>(null);
  const broken = useSessions((x) => interruptions(x.sessions.map((s) => x.lastKnown(s.sessionId) ?? s)).map((i) => i.session));
  const all = useMemo(() => interruptions(broken), [broken]);
  const [open, setOpen] = useState(false);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  // By interruption (continueMessageId): the next one starts without.
  const [errors, setErrors] = useState<Record<string, string>>({});
  // Those being continued, put away or archived: their buttons wait for the answer. inflight is checked at the click,
  // before React shows busy, so a second click sends nothing.
  const inflight = useRef(new Set<string>());
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set());
  const [through, setThrough] = useState<{ n: number; of: number }>();
  const rows = useLeavingRows(open ? all : all.slice(0, PREVIEW));
  if (rows.length === 0) return null;

  const pickable = all.filter((i) => i.continues);
  const chosen = pickable.filter((i) => picked.has(i.session.sessionId));
  const allPicked = pickable.length > 0 && chosen.length === pickable.length;

  const pick = (id: string, on: boolean) =>
    setPicked((was) => {
      const next = new Set(was);
      if (on) next.add(id);
      else next.delete(id);
      return next;
    });

  /** Runs one of a session's actions; false when it failed, why said in its row, or when one is under way. */
  const act = async (s: Session, run: () => Promise<unknown>): Promise<boolean> => {
    const id = s.sessionId;
    if (inflight.current.has(id)) return false;
    inflight.current.add(id);
    setBusy(new Set(inflight.current));
    const key = continueMessageId(s);
    setErrors(({ [key]: _, ...rest }) => rest);
    try {
      await run();
      pick(id, false);
      return true;
    } catch (e) {
      setErrors((was) => ({ ...was, [key]: whyNot(st, s, e) }));
      return false;
    } finally {
      inflight.current.delete(id);
      setBusy(new Set(inflight.current));
    }
  };
  const goOn = (s: Session) =>
    act(s, async () => {
      const r = await local.sendMessage({ sessionId: s.sessionId, text: t("unfinished.prompt"), attachments: [], clientMessageId: continueMessageId(s) });
      if (r.session) st.noteSession(r.session);
    });
  const putAway = (s: Session, dismissed: boolean) =>
    act(s, async () => {
      const r = await local.setInterruptionDismissed({ sessionId: s.sessionId, dismissed });
      if (r.session) st.noteSession(r.session);
    });

  /** Runs one action on several, a few at a time: which went, and how many didn't (their rows say why). */
  const each = async (items: Interruption[], run: (s: Session) => Promise<boolean>, step?: (n: number) => void) => {
    const went: Session[] = [];
    await eachOf(items, async (i) => void ((await run(i.session)) && went.push(i.session)), 4, step);
    return { went, failed: items.length - went.length };
  };
  const goOnChosen = async () => {
    setThrough({ n: 0, of: chosen.length });
    const { went, failed } = await each(chosen, goOn, (n) => setThrough({ n, of: chosen.length }));
    setThrough(undefined);
    if (failed > 0) st.show(t("unfinished.continuedSome", { count: went.length, failed }), undefined, "error");
    else st.show(t("unfinished.continuedAll", { count: went.length }));
  };
  const putAllAway = async () => {
    const { went, failed } = await each(all, (s) => putAway(s, true));
    const undo = went.length > 0 ? () => void Promise.all(went.map((s) => putAway(s, false))) : undefined;
    if (failed > 0) st.show(t("unfinished.dismissedSome", { count: went.length, failed }), undo, "error");
    else st.show(t("unfinished.dismissedAll", { count: went.length }), undo);
  };
  const pickAll = () => {
    if (!allPicked) setOpen(true); // nothing is taken unseen
    setPicked(new Set(allPicked ? [] : pickable.map((i) => i.session.sessionId)));
  };

  return (
    <section id="ov-unfinished" aria-label={t("unfinished.title")}>
      <div className="sec-h">
        {t("unfinished.title")}
        <span className="n">{all.length}</span>
        <span className="uf-acts">
          {pickable.length > 1 && (
            <>
              <button type="button" className="btn sm" aria-pressed={allPicked} disabled={through !== undefined} onClick={pickAll}>{t("unfinished.selectAll")}</button>
              <button type="button" className="btn sm soft-accent" disabled={chosen.length === 0 || through !== undefined} onClick={() => void goOnChosen()}>
                <Icon name="play" className="sm" />
                {through ? t("unfinished.continueProgress", through) : t("unfinished.continueSelected")}
                {!through && chosen.length > 0 && <span className="btn-n">{chosen.length}</span>}
              </button>
            </>
          )}
          {all.length > 1 && (
            <button type="button" className="btn sm" title={t("unfinished.dismissHint")} disabled={busy.size > 0} onClick={() => void putAllAway()}>{t("unfinished.dismissAll")}</button>
          )}
        </span>
      </div>
      <div className="card attn" role="list" ref={list}>
        <Glide of={list} order={`u ${rows.map((r) => r.item.session.sessionId).join(" ")}`}>
        {rows.map(({ item: i, leaving }) => {
          const s = i.session;
          const id = s.sessionId;
          const pending = busy.has(id);
          const error = errors[continueMessageId(s)];
          const machine = machineName(st, s.machineId);
          const gone = st.sessionsUnreachable.some((u) => u.machineId === s.machineId);
          const detail = [interruptionDetail(i, now), gone && !error ? t("unfinished.unreachable", { machine }) : ""].filter(Boolean).join(" · ");
          return (
            <div key={id} data-glide={id} className={`arow uf ${leaving ? "leaving" : ""}`} role="listitem" inert={leaving}>
              {pickable.length > 1 && (
                <span className="uf-pick">
                  {i.continues && <Check on={picked.has(id)} set={(on) => pick(id, on)} label={t("unfinished.select", { title: displayTitle(s) })} disabled={through !== undefined} />}
                </span>
              )}
              <div className="at">
                <b title={displayTitle(s)}>{displayTitle(s)}</b>
                <span>
                  <i className={`uf-why ${i.why}`}>{interruptionTitle(i.why)}</i>
                  {[s.projectId, machine, agoText(i.at, now)].filter(Boolean).join(" · ")}
                </span>
                {detail !== "" && <span className="wrap">{detail}</span>}
                {error && <span className="wrap uf-err" role="alert">{error}</span>}
              </div>
              <div className="arow-acts">
                {i.continues ? (
                  <button className="btn soft-accent" disabled={pending} onClick={() => void goOn(s).then((ok) => ok && st.show(t("unfinished.continued", { title: displayTitle(s) })))}>
                    <Icon name="play" className="sm" />
                    {t(pending ? "unfinished.continuing" : "unfinished.continue")}
                  </button>
                ) : i.resumesAt ? (
                  <span className="uf-wait"><Icon name="clock" className="sm" />{interruptionResumes(i.resumesAt, now)}</span>
                ) : (
                  <span className="uf-wait">{t("unfinished.agentsOwn", { agent: grantLabel(st, s) })}</span>
                )}
                <button className="btn" onClick={() => st.select(id)}>{t("unfinished.open")}</button>
                {isArchivable(s) && (
                  <button className="btn" disabled={pending} onClick={() => void act(s, () => archive(st, s))}>{t("unfinished.archive")}</button>
                )}
                <button
                  className="btn"
                  title={t("unfinished.dismissHint")}
                  disabled={pending}
                  onClick={() => void putAway(s, true).then((ok) => ok && st.show(t("unfinished.dismissed", { title: displayTitle(s) }), () => void putAway(s, false)))}
                >
                  {t("unfinished.dismiss")}
                </button>
              </div>
            </div>
          );
        })}
        </Glide>
        {all.length > PREVIEW && (
          <button type="button" className="uf-more" aria-expanded={open} onClick={() => setOpen(!open)}>
            {open ? t("unfinished.showLess") : t("unfinished.showAll", { count: all.length })}
          </button>
        )}
      </div>
    </section>
  );
}

/** Why an action on s failed: its machine out of reach, by its name, else as every error is worded. */
function whyNot(st: Store, s: Session, e: unknown): string {
  const away = e instanceof ConnectError && e.code === Code.Unavailable && !reasonText(e) && !st.machines.find((m) => m.machineId === s.machineId)?.local;
  return away ? i18n.t("overview:unfinished.offline", { machine: machineName(st, s.machineId) }) : errorText(e);
}

/** The rows, and for LEAVE_MS more those that just went, where they were (`leaving`), so they fade instead of vanishing. */
function useLeavingRows(items: Interruption[]): { item: Interruption; leaving: boolean }[] {
  const [shown, setShown] = useState(items);
  const ids = new Set(items.map((i) => i.session.sessionId));
  const gone = shown.filter((i) => !ids.has(i.session.sessionId));
  useEffect(() => {
    if (gone.length === 0) return setShown(items);
    const id = setTimeout(() => setShown(items), LEAVE_MS);
    return () => clearTimeout(id);
    // Only when who is listed changes: the rows' own words come from items.
  }, [items.map((i) => i.session.sessionId).join(), gone.length]);
  const rows = items.map((item) => ({ item, leaving: false }));
  for (const item of gone) rows.splice(shown.indexOf(item), 0, { item, leaving: true });
  return rows;
}

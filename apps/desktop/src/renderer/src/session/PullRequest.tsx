import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Workspace } from "@aide/proto/identity";
import { GhStatus, PullRequestState, SessionStatus, type PullRequestComment, type Session, type SessionPullRequest } from "@aide/proto/session";
import { local } from "../api";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import { Dialog } from "./markdown/Dialog";
import { desktopOutbox } from "./outbox";
import { classifyCheck, commentPlace, countChecks, fixChecksMessage, openPullRequestMessage, reviewCommentsMessage, sortChecks, type CheckClass } from "./prMessages";
import "./prPanel.css";

// The session's pull request on GitHub (工单 #190, docs/pull-requests.md), in the session's settings beside its
// review: what the machine's own gh says of the session's branch, its checks and its review comments, and what to
// hand the agent from them. Whatever is sent goes into the session as the owner's message, as the composer sends.

/** The PR section, for a worktree session with a branch of its own. */
export function PullRequest({ s }: { s: Session }) {
  if (s.workspace === Workspace.IN_PLACE || s.branch === "") return null;
  return <PullRequestSection s={s} />;
}

/** Only a session the owner started takes the owner's messages, and not once archived (as its composer). */
function canSend(s: Session): boolean {
  return s.createdBy === "owner" && s.status !== SessionStatus.ARCHIVED;
}

/** Opens a link of GitHub's (or a check's CI) in the browser: web pages only. */
function openLink(url: string) {
  if (/^https:\/\//i.test(url)) window.aide?.openExternal(url);
}

/**
 * The sessions whose pull request the owner asked to see in this run of the app: GitHub is asked only once the owner
 * asks (opening the settings is not asking), then again each time the settings open, from the machine's 30 s keep.
 */
const asked = new Set<string>();

function PullRequestSection({ s }: { s: Session }) {
  const { t } = useTranslation("session");
  const [wanted, setWanted] = useState(() => asked.has(s.sessionId));
  const [pr, setPr] = useState<SessionPullRequest>();
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [shown, setShown] = useState(false);
  const [compose, setCompose] = useState<string>();
  const load = useCallback(
    (fresh: boolean) => {
      setLoading(true);
      return local.getSessionPullRequest({ sessionId: s.sessionId, fresh }).then(
        (r) => (setPr(r), setError("")),
        (e) => setError(errorText(e)),
      ).finally(() => setLoading(false));
    },
    [s.sessionId],
  );
  useEffect(() => {
    setPr(undefined);
    setError("");
    if (!wanted) return;
    asked.add(s.sessionId);
    void load(false);
  }, [load, wanted, s.sessionId]);
  const counts = pr ? countChecks(pr.checks) : undefined;
  return (
    <aside className="insp" aria-label={t("pr.title")}>
      <h3 className="insp-h">{t("pr.title")}</h3>
      <ul className="insp-facts pr-facts">
        {!wanted ? (
          <li>
            <button className="insp-pick" onClick={() => setWanted(true)}>
              <Icon name="branch" />
              <span>{t("pr.show")}</span>
            </button>
          </li>
        ) : error !== "" ? (
          <li className="pr-wrap pr-err" role="alert">
            <Icon name="warn" />
            <span>{error}</span>
          </li>
        ) : !pr ? (
          <li>
            <Icon name="clock" />
            <span className="dim">{t("pr.loading")}</span>
          </li>
        ) : pr.gh === GhStatus.MISSING ? (
          <li className="pr-wrap pr-err">
            <Icon name="warn" />
            <span>{t("pr.ghMissing")}</span>
          </li>
        ) : pr.gh === GhStatus.SIGNED_OUT ? (
          <li className="pr-wrap pr-err">
            <Icon name="warn" />
            <span>{t("pr.ghSignedOut")}</span>
          </li>
        ) : pr.none ? (
          <>
            <li className="pr-wrap">
              <Icon name="branch" />
              <span className="dim">{t("pr.none")}</span>
            </li>
            <li className="pr-act">
              <button className="btn sm" disabled={!canSend(s)} title={canSend(s) ? undefined : t("pr.notYours")}
                onClick={() => setCompose(openPullRequestMessage({ branch: pr.branch, base: s.repoBranch, repo: pr.repo }))}>
                {t("pr.openPr")}
              </button>
            </li>
          </>
        ) : (
          <>
            <li>
              <button className="insp-pick" onClick={() => setShown(true)}>
                <Icon name="branch" />
                <span>
                  #{pr.number} {pr.title}
                </span>
              </button>
            </li>
            <li className="pr-wrap pr-summary">
              <span className={counts && counts.failed > 0 ? "pr-err" : "dim"}>
                {t(`pr.state.${stateKey(pr)}`)}
                {counts && counts.failed > 0 ? ` · ${t("pr.failedCount", { count: counts.failed })}` : ""}
                {pr.comments.length > 0 ? ` · ${t("pr.commentCount", { count: pr.comments.length })}` : ""}
              </span>
            </li>
          </>
        )}
      </ul>
      {shown && pr && !pr.none && pr.gh === GhStatus.OK && (
        <PullRequestDialog s={s} pr={pr} loading={loading} onRefresh={() => void load(true)} onClose={() => setShown(false)} />
      )}
      {compose !== undefined && <OpenPullRequest s={s} initial={compose} onClose={() => setCompose(undefined)} onDone={() => void load(true)} />}
    </aside>
  );
}

function stateKey(pr: SessionPullRequest): "draft" | "open" | "merged" | "closed" {
  if (pr.state === PullRequestState.MERGED) return "merged";
  if (pr.state === PullRequestState.CLOSED) return "closed";
  return pr.draft ? "draft" : "open";
}

const marks: Record<CheckClass, string> = { failed: "x", pending: "clock", passed: "check", skipped: "minus" };

/** The pull request in full: its checks, failed first, and its comments, to hand to the agent. */
function PullRequestDialog({ s, pr, loading, onRefresh, onClose }: { s: Session; pr: SessionPullRequest; loading: boolean; onRefresh: () => void; onClose: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const checks = useMemo(() => sortChecks(pr.checks), [pr.checks]);
  const failed = checks.filter((c) => classifyCheck(c) === "failed");
  const [chosen, setChosen] = useState<Set<string>>(new Set());
  const writable = canSend(s);
  const head = { number: pr.number, title: pr.title, url: pr.url };
  const send = (text: string) => {
    desktopOutbox().enqueue(s.sessionId, text, [], s.progress?.lastEventSeq);
    st.show(t("pr.sent"));
    onClose();
  };
  const toggle = (c: PullRequestComment) =>
    setChosen((was) => {
      const next = new Set(was);
      if (!next.delete(c.id)) next.add(c.id);
      return next;
    });
  return (
    <Dialog label={t("pr.dialog", { number: pr.number })} width={760} onClose={onClose}>
      <div className="pr-panel">
        <header className="pr-head">
          <div className="pr-title">
            <h3>
              #{pr.number} {pr.title}
            </h3>
            <span className={`pr-chip pr-${stateKey(pr)}`}>{t(`pr.state.${stateKey(pr)}`)}</span>
            {pr.reviewDecision !== "" && <span className="pr-chip">{t(`pr.decision.${pr.reviewDecision}`, { defaultValue: pr.reviewDecision })}</span>}
          </div>
          <div className="pr-tools">
            <button className="btn sm" disabled={loading} onClick={onRefresh}>{t(loading ? "pr.refreshing" : "pr.refresh")}</button>
            <button className="btn sm" onClick={() => openLink(pr.url)}>{t("pr.openOnGitHub")}</button>
          </div>
        </header>
        {!writable && <p className="pr-note dim">{t("pr.notYours")}</p>}

        <section className="pr-sec" aria-label={t("pr.checks")}>
          <div className="pr-sec-h">
            <h4>{t("pr.checks")}</h4>
            {failed.length > 0 && (
              <button className="btn sm primary" disabled={!writable} onClick={() => send(fixChecksMessage(head, pr.checks))}>
                {t("pr.fixChecks")}
              </button>
            )}
          </div>
          {checks.length === 0 ? (
            <p className="dim">{t("pr.noChecks")}</p>
          ) : (
            <ul className="pr-checks">
              {checks.map((c, i) => {
                const k = classifyCheck(c);
                return (
                  <li key={`${c.name}-${i}`} className={`pr-check pr-${k}`} data-check={k}>
                    <Icon name={marks[k]} />
                    <span className="pr-check-name">{c.name}</span>
                    {c.workflow !== "" && <span className="dim">{c.workflow}</span>}
                    <span className="pr-check-state dim">{t(`pr.check.${k}`)}</span>
                    {c.url !== "" && (
                      <button className="link" onClick={() => openLink(c.url)}>{t("pr.details")}</button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
        </section>

        <section className="pr-sec" aria-label={t("pr.comments")}>
          <div className="pr-sec-h">
            <h4>{t("pr.comments")}</h4>
            {pr.comments.length > 0 && (
              <button className="btn sm" disabled={!writable || chosen.size === 0}
                onClick={() => send(reviewCommentsMessage(head, pr.comments.filter((c) => chosen.has(c.id))))}>
                {t("pr.sendComments", { count: chosen.size })}
              </button>
            )}
          </div>
          {pr.comments.length === 0 ? (
            <p className="dim">{t("pr.noComments")}</p>
          ) : (
            <ul className="pr-comments">
              {pr.comments.map((c) => (
                <li key={c.id} className="pr-comment">
                  <label className="pr-comment-h">
                    <input type="checkbox" checked={chosen.has(c.id)} disabled={!writable} onChange={() => toggle(c)} />
                    <b>{c.author || "?"}</b>
                    <span className="dim">{commentPlace(c)}</span>
                  </label>
                  <div className="pr-body">{c.body}{c.truncated ? "…" : ""}</div>
                  {c.url !== "" && (
                    <button className="link" onClick={() => openLink(c.url)}>{t("pr.openComment")}</button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </section>
      </div>
    </Dialog>
  );
}

/**
 * 「让 agent 开 PR」: the message to the agent shown first, to edit; sending pushes the branch (the owner asked for
 * it here) and then sends the message.
 */
function OpenPullRequest({ s, initial, onClose, onDone }: { s: Session; initial: string; onClose: () => void; onDone: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const [text, setText] = useState(initial);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const go = async () => {
    setBusy(true);
    setError("");
    try {
      await local.pushSession({ sessionId: s.sessionId });
      desktopOutbox().enqueue(s.sessionId, text, [], s.progress?.lastEventSeq);
      st.show(t("pr.openPrSent", { branch: s.branch }));
      onDone();
      onClose();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog label={t("pr.openPrTitle")} width={640} onClose={onClose}>
      <div className="pr-panel">
        <h3>{t("pr.openPrTitle")}</h3>
        <p className="dim">{t("pr.openPrHint", { branch: s.branch })}</p>
        <textarea className="pr-compose" aria-label={t("pr.openPrMessage")} value={text} onChange={(e) => setText(e.target.value)} rows={12} />
        {error !== "" && <p className="pr-err" role="alert">{error}</p>}
        <div className="pr-actions">
          <button className="btn" onClick={onClose}>{t("pr.cancel")}</button>
          <button className="btn primary" disabled={busy || text.trim() === ""} onClick={() => void go()}>{t("pr.pushAndSend")}</button>
        </div>
      </div>
    </Dialog>
  );
}

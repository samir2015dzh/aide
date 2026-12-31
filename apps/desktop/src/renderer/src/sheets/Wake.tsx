import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { OpenWakeLinkResponse, WakeCheck, WakeRing } from "@aide/proto/local";
import { agoText, dateOf } from "@aide/core";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { Icon } from "../icons";
import { CopyButton } from "../components";
import { ConfirmInline } from "../ConfirmInline";
import { useCloseSheet, useSheetDirty } from "./close";
import { useNow, useStore, type Sheet } from "../store";
import { ErrorLine, useAction } from "./common";
import { problemText, stepText, urlProblem } from "../doorbells";

// An agent's doorbell (docs/agent-names.md §7): the webhook Aide calls
// when messages wait for the agent, or one of its bots. Only a bot that can
// be woken asks for one: it makes its routine, then hands its owner a wake
// link (aide://wake?code=…), which opens this sheet at two steps, the
// routine's URL and key, and a first ring. The key goes from here to
// Aide's vault; neither the bot nor its model ever sees it.

type Step = "approve" | "webhook" | "check" | "manage";

/**
 * Why a webhook didn't take a call, in the app's words: where the relay's ring stopped (工单 #228, #229: the relay
 * rings it, as it will for messages), or how the webhook answered; else the reason Aide gave.
 */
export function wakeReason(status: number, reason: string, step = "", target = ""): string {
  if (step && step !== "http") return stepText(step, target, reason);
  if (status === 400) return i18n.t("sheets:wake.reason400");
  if (status === 401 || status === 403) return i18n.t("sheets:wake.reasonKey", { status });
  if (status === 404 || status === 410) return i18n.t("sheets:wake.reasonURL", { status });
  if (status === 429) return i18n.t("sheets:wake.reasonBusy");
  if (status >= 500) return i18n.t("sheets:wake.reasonFailed", { status });
  // Any other answer, or none: in words, never the relay's own English (工单 #235).
  if (status > 0) return i18n.t("sheets:wake.reasonStatus", { status });
  return reason ? i18n.t("sheets:wake.reasonUnreachable") : "";
}

/** A doorbell's state in the app's words: on, broken (it stopped ringing), failing (it rings, but doesn't get through). */
export function stateText(state: string): string {
  return i18n.t(state === "on" ? "sheets:wake.on" : state === "failing" ? "sheets:wake.failing" : "sheets:wake.broken");
}

/** A URL's host, which a failing ring names. */
export function hostOf(u: string): string {
  try {
    return new URL(u).host;
  } catch {
    return u;
  }
}

/** The Authorization header a key goes in: Grok's routines take a bearer key. */
function bearer(key: string): string {
  const k = key.trim();
  return !k || /^bearer\s/i.test(k) ? k : `Bearer ${k}`;
}

/**
 * A routine's URL and key from what was pasted: one of them, or both at once
 * (Grok's Webhook section copied whole), its labels left out.
 */
export function splitWebhook(text: string): { url?: string; key?: string } {
  const url = /https?:\/\/[^\s"'<>]+/.exec(text)?.[0];
  if (!url) return { key: text };
  const rest = text
    .replace(url, " ")
    .replace(/\b(POST to|key|header|authorization:?|bearer)\b/gi, " ")
    .split(/\s+/)
    .filter((w) => w && !/^[:：-]+$/.test(w));
  return { url, key: rest.length ? rest[rest.length - 1] : undefined };
}

/** Grok's routines don't check signatures: their owners never need the signing secret. */
function isGrok(url: string): boolean {
  try {
    return new URL(url).hostname.endsWith("cursor.sh");
  } catch {
    return false;
  }
}

/** What a past ring was, and what came of it. */
function ringText(r: WakeRing, doorbellName: string): string {
  const why = r.check ? i18n.t("sheets:wake.ringTry") : r.as && r.as !== doorbellName ? i18n.t("sheets:wake.ringNewFor", { name: r.as }) : i18n.t("sheets:wake.ringNew");
  const what = r.status >= 200 && r.status < 300 ? i18n.t("sheets:wake.ringOK") : wakeReason(r.status, "unreachable");
  return `${why} · ${what}`;
}

export function WakeSheet({ sheet }: { sheet: Extract<Sheet, { kind: "wake" }> }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const now = useNow(30_000);
  // From a link or a request waiting in Needs You (工单 #228): what the agent gave, approved as it is; else typed.
  const fromRequest = !!(sheet.code || sheet.requestId);
  const [req, setReq] = useState<OpenWakeLinkResponse>();
  const [given, setGiven] = useState(false);
  // Steps only for setting one up from a link; changing one's URL and key is a page of its own.
  const order: Step[] = fromRequest ? [req?.url && given ? "approve" : "webhook", "check"] : [];
  const [step, setStep] = useState<Step>(sheet.wake ? "manage" : "webhook");
  const [wake, setWake] = useState(sheet.wake);
  const name = sheet.wake?.name ?? sheet.name ?? "";
  const [url, setURL] = useState("");
  const [key, setKey] = useState("");
  const [check, setCheck] = useState<WakeCheck>();
  const [saved, setSaved] = useState(false);
  const [secret, setSecret] = useState("");
  const act = useAction();
  // The signing secret is shown once: closing before it was copied asks first (工单 #291 #6).
  const [copied, setCopied] = useState(false);
  const showSecret = saved && !!secret && !isGrok(given ? (req?.url ?? "") : url.trim());
  // A URL or key typed and not saved yet, or a secret not copied, asks before closing (工单 #291 #3).
  useSheetDirty(
    showSecret && !copied
      ? { ask: t("wake.unsavedSecret"), keep: t("hooks.goCopy"), drop: t("hooks.closeAnyway") }
      : !saved && (url.trim() !== "" || key.trim() !== ""),
  );
  const close = useCloseSheet();
  const who = name || sheet.agent;
  const replacing = !!sheet.wake;
  useEffect(() => {
    if (!fromRequest) return;
    void act.go(() =>
      local.openWakeLink({ code: sheet.code ?? "", requestId: sheet.requestId ?? "" }).then((o) => {
        setReq(o);
        if (o.url) {
          setGiven(true);
          setStep((s) => (s === "webhook" ? "approve" : s));
        }
      }),
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sheet.code, sheet.requestId]);
  // As it is now: it may have rung since the list was read.
  useEffect(() => {
    if (!sheet.wake) return;
    const doorbell = sheet.wake.name;
    local.listWakes({ clientId: sheet.clientId }).then((r) => {
      const w = r.wakes.find((x) => x.name === doorbell);
      if (w) setWake(w);
    }, () => {});
  }, [sheet.clientId, sheet.wake]);

  const save = async (keep: boolean, asGiven = given && step !== "webhook") => {
    setGiven(asGiven);
    setStep("check");
    setCheck(undefined);
    await act.go(async () => {
      // From a link or a request, it names the agent and the name (and works once); as given, the relay takes the
      // webhook and key the agent gave (工单 #228). When the owner replaced the agent's URL with another endpoint,
      // omit code/requestId so no older relay can forward the agent's sealed credentials to the new URL.
      const replacedURL = !asGiven && !!req?.url && url.trim() !== req.url;
      const to =
        replacedURL && req?.clientId
          ? { clientId: req.clientId, name: req.name }
          : sheet.code
            ? { code: sheet.code }
            : sheet.requestId
              ? { requestId: sheet.requestId }
              : { clientId: sheet.clientId, name };
      const res = await local.setWake({ ...to, url: asGiven ? "" : url.trim(), authorization: asGiven ? "" : bearer(key), keep });
      setCheck(res.check);
      setSaved(!!res.wake);
      setSecret(res.signingSecret);
    });
  };
  const checkNow = () =>
    act.go(async () => {
      const res = await local.checkWake({ clientId: sheet.clientId, name: name });
      setWake(res.wake);
      setCheck(res.check);
    });
  // Asked in place: cancelling keeps this sheet (工单 #291 #5).
  const remove = () =>
    act.go(async () => {
      await local.clearWake({ clientId: sheet.clientId, name });
      st.show(t("wake.removed", { name: who }));
      st.set({ sheet: null });
    });
  // Either box takes both at once.
  const paste = (text: string, into: "url" | "key") => {
    const p = splitWebhook(text);
    if (p.url && (into === "key" || p.key)) {
      setURL(p.url);
      setKey(p.key ?? "");
    } else if (into === "url") setURL(text);
    else setKey(text);
  };

  const n = order.indexOf(step);
  // On to the next step from the right, back to an earlier one (or to what is set up) from the left.
  const was = useRef({ step, way: "" });
  if (was.current.step !== step) was.current = { step, way: n > order.indexOf(was.current.step) ? "step-on" : "step-back" };
  const kicker = n >= 0 && (
    <>
      <div className="wk-dots" aria-hidden="true">
        {order.map((s, i) => <i key={s} className={i <= n ? "on" : ""} />)}
      </div>
      <div className="wk-kicker">{t("wake.step", { n: n + 1, total: order.length })}</div>
    </>
  );

  if (step === "manage" && wake) {
    return (
      <div key="manage" className={was.current.way}>
        <h3 id="sheet-title">{t("wake.manageTitle", { name: who })}</h3>
        <p className="sub">{t("wake.manageSub")}</p>
        <div className="wk-kv" role="list">
          <div role="listitem"><span>{t("wake.state")}</span><b className={wake.state === "on" ? "wk-state" : "wk-state bad"}><i />{stateText(wake.state)}</b></div>
          <div role="listitem"><span>{t("wake.webhook")}</span><b className="mono sel-text">{wake.url}</b></div>
          <div role="listitem"><span>{t("wake.waiting")}</span><b>{wake.waiting}</b></div>
        </div>
        <div className="wk-lab">{t("wake.recent")}</div>
        <div className="wk-kv" role="list" aria-label={t("wake.recent")}>
          {wake.recent.length ? (
            wake.recent.map((r, i) => {
              const at = dateOf(r.at);
              return <div role="listitem" key={i}><span>{at ? agoText(at, now) : ""}</span><b>{ringText(r, wake.name)}</b></div>;
            })
          ) : (
            <div role="listitem"><span>{t("wake.never")}</span></div>
          )}
        </div>
        {wake.state !== "on" && <p className="sheet-err">{wakeReason(wake.lastStatus, wake.reason, wake.step, hostOf(wake.url))}</p>}
        {check?.ok && <p className="sheet-note muted">{t("wake.checkedOK")}</p>}
        <ErrorLine text={act.error} />
        <div className="sheet-foot">
          <span className="left">
            <ConfirmInline label={t("wake.remove")} ask={`${t("wake.removeTitle", { name: who })} ${t("wake.removeMessage")}`} confirm={t("wake.removeButton")} disabled={act.busy} run={remove} />
          </span>
          <button className="btn" disabled={act.busy} onClick={checkNow}>{t("wake.tryNow")}</button>
          <button className="btn" onClick={() => setStep("webhook")}>{t("wake.replace")}</button>
          <button className="btn primary" onClick={close}>{t("done")}</button>
        </div>
      </div>
    );
  }

  const typed = urlProblem(url);
  const problems = req?.problems ?? [];
  return (
    <>
      {kicker}
      {step === "approve" && req && (
        <div key="approve" className={was.current.way}>
          <h3 id="sheet-title">{t("wake.approveTitle", { name: who })}</h3>
          <p className="sub">{t("wake.approveSub", { agent: who })}</p>
          <div className="wk-kv" role="list">
            <div role="listitem"><span>{t("wake.webhook")}</span><b className="mono sel-text">{req.url}</b></div>
            <div role="listitem"><span>{t("wake.keyGiven")}</span><b className="mono">{req.authorizationHint || t("wake.noKey")}</b></div>
            {req.signingSecretHint && <div role="listitem"><span>{t("wake.secretGiven")}</span><b className="mono">{req.signingSecretHint}</b></div>}
          </div>
          {req.authorizationHint && <p className="sheet-note muted">{t("wake.hintNote")}</p>}
          {problems.length > 0 && (
            <div className="sheet-err" role="alert">
              <b>{t("wake.problemsTitle")}</b>
              <ul>{problems.map((p) => <li key={p.field + p.code}>{problemText(p)}</li>)}</ul>
              <span>{t("wake.problemsFix", { agent: who })}</span>
            </div>
          )}
          <ErrorLine text={act.error} />
          <div className="sheet-foot">
            <button className="btn left" onClick={() => (setGiven(false), setStep("webhook"))}>{t("wake.editInstead")}</button>
            <button className="btn" onClick={close}>{t("cancel")}</button>
            <button className="btn primary" disabled={problems.length > 0 || act.busy} onClick={() => save(false, true)}>{t("wake.approve")}</button>
          </div>
        </div>
      )}
      {step === "webhook" && (
        <div key="webhook" className={was.current.way}>
          <h3 id="sheet-title">{sheet.code ? t("wake.linkTitle", { name: who }) : t("wake.webhookTitle")}</h3>
          <p className="sub">{sheet.code ? t("wake.linkSub", { agent: who }) : t("wake.webhookSub")}</p>
          <label className="wk-lab" htmlFor="wk-url">{t("wake.url")}</label>
          <input id="wk-url" className="field mono" placeholder="https://…" value={url} autoFocus aria-invalid={!!typed} onChange={(e) => paste(e.target.value, "url")} />
          {typed && <p className="sheet-err" role="alert">{problemText(typed)}</p>}
          <label className="wk-lab" htmlFor="wk-key">{t("wake.key")}</label>
          <input id="wk-key" className="field" type="password" placeholder={t("wake.keyPlaceholder")} value={key} onChange={(e) => paste(e.target.value, "key")}
            onKeyDown={(e) => e.key === "Enter" && url.trim() && !typed && save(false, false)} />
          <p className="sheet-note muted">{sheet.code ? `${t("wake.webhookSub")} ${t("wake.pasteNote")}` : t("wake.pasteNote")}</p>
          <ErrorLine text={act.error} />
          <div className="sheet-foot">
            {replacing ? <button className="btn left" onClick={() => setStep("manage")}>{t("wake.back")}</button> : <button className="btn left" onClick={close}>{t("cancel")}</button>}
            <button className="btn primary" disabled={!url.trim() || !!typed} onClick={() => save(false, false)}>{t("wake.tryNow")}</button>
          </div>
        </div>
      )}
      {step === "check" && (
        <div key="check" className={was.current.way}>
          {act.busy ? (
            <div key="busy" className="big-ok" role="status">
              <span className="wk-spin" />
              <b style={{ fontSize: 15 }} id="sheet-title">{t("wake.trying")}</b>
              <span className="muted" style={{ fontSize: 12.5 }}>{t("wake.tryingSub")}</span>
            </div>
          ) : check?.ok ? (
            <div key="ok" className="big-ok swap" role="status">
              <span className="okc"><Icon name="check" /></span>
              <b style={{ fontSize: 15 }} id="sheet-title">{t("wake.ok")}</b>
              <span className="muted" style={{ fontSize: 12.5 }}>{t("wake.okSub")}</span>
              <span className="muted" style={{ fontSize: 11.5 }}>{t("wake.okCost")}</span>
            </div>
          ) : (
            <div key="bad" className="big-ok swap" role="status">
              <span className="okc bad">!</span>
              <b style={{ fontSize: 15 }} id="sheet-title">{saved ? t("wake.savedBroken") : t("wake.failed")}</b>
              <span className="muted" style={{ fontSize: 12.5 }}>{check ? wakeReason(check.status, check.reason, check.step, check.target) : act.error}</span>
            </div>
          )}
          {/* In view with its copy button: it is not shown again (工单 #291 #6). */}
          {showSecret && (
            <div className="wk-how">
              <p className="sheet-note">{t("wake.secret")}</p>
              <div className="msgbox sel-text">{secret}</div>
              <CopyButton text={secret} label={t("wake.copySecret")} onCopied={() => setCopied(true)} />
            </div>
          )}
          {!act.busy && (
            <div className="sheet-foot">
              {saved ? (
                <button className="btn primary" onClick={close}>{t("done")}</button>
              ) : (
                <>
                  {check && <button className="btn left" onClick={() => save(true, given)}>{t("wake.saveAnyway")}</button>}
                  <button className="btn primary" onClick={() => setStep(given ? "approve" : "webhook")}>{t("wake.goBack")}</button>
                </>
              )}
            </div>
          )}
        </div>
      )}
    </>
  );
}

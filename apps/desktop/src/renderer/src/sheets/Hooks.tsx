import { useEffect, useState } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import type { Hook, HookDeliveryView, HookSecret } from "@aide/proto/machine";
import { agoText, dateOf } from "@aide/core";
import { Unfold } from "../Fold";
import { local } from "../api";
import { Icon } from "../icons";
import { CopyButton } from "../components";
import { ConfirmInline } from "../ConfirmInline";
import { useCloseSheet, useSheetDirty } from "./close";
import { errorText, useNow, useStore, type Sheet } from "../store";
import { ErrorLine, useAction } from "./common";

// A chat's inbound webhooks (工单 #281 A): a URL an outside service posts
// to, whose events land in this chat and wake its agents. Each hook has its
// own token (a GitHub hook, its secret), shown here once when it is made or
// renewed; the relay keeps only its hash. The app's test goes the way a
// request goes, and says in place whether and how fast it reached the chat.

/** What became of a delivery, in the app's words. */
function stateWord(t: TFunction<"sheets">, s: string): string {
  switch (s) {
    case "handled":
      return t("hooks.stateHandled");
    case "waiting":
      return t("hooks.stateWaiting");
    case "taken":
      return t("hooks.stateTaken");
    case "refused":
      return t("hooks.stateRefused");
    default:
      return t("hooks.stateExpired");
  }
}

/** A test's result as shown: it reached the chat (and how fast), or why not. */
type Tested = { ok: boolean; ms: number; why: string };

function curlFor(h: Hook, secret: string): string {
  return `curl -X POST '${h.url}' \\\n  -H 'Authorization: Bearer ${secret}' \\\n  -H 'Content-Type: application/json' \\\n  -d '{"message":"hello from curl"}'`;
}

// One copy button for the app: a refused copy says so (工单 #291 #19).
const Copy = CopyButton;

function Delivery({ d, now }: { d: HookDeliveryView; now: Date }) {
  const { t } = useTranslation("sheets");
  const at = dateOf(d.receivedAt);
  return (
    <div className="frow" role="listitem">
      <span className="ft">
        <span>
          {d.test ? t("hooks.testTag") + " · " : ""}
          {d.summary || d.event || d.source}
        </span>
        <span className="fdesc">
          {stateWord(t, d.state)}
          {at ? ` · ${agoText(at, now)}` : ""}
          {d.event ? ` · ${d.event}` : ""}
          {d.duplicates > 0 ? ` · ${t("hooks.duplicates", { count: d.duplicates })}` : ""}
        </span>
      </span>
    </div>
  );
}

export function HooksSheet({ sheet }: { sheet: Extract<Sheet, { kind: "hooks" }> }) {
  const { t } = useTranslation("sheets");
  const st = useStore();
  const now = useNow(30_000);
  const act = useAction();
  const [hooks, setHooks] = useState<Hook[]>();
  const [shown, setShown] = useState<HookSecret>();
  const [tests, setTests] = useState<Record<string, Tested | "running">>({});
  const [name, setName] = useState("");
  // The token is shown once: closing before it was copied asks first (工单 #291 #6).
  const [copied, setCopied] = useState(false);
  useEffect(() => setCopied(false), [shown]);
  useSheetDirty(shown && !copied ? { ask: t("hooks.unsavedSecret"), keep: t("hooks.goCopy"), drop: t("hooks.closeAnyway") } : false);
  const close = useCloseSheet();
  const ref = { machineId: sheet.machineId };
  const read = () =>
    local.listHooks({ ...ref, roomId: sheet.roomId }).then(
      (r) => setHooks(r.hooks),
      (e) => {
        setHooks((h) => h ?? []);
        throw e;
      },
    );
  useEffect(() => {
    void act.go(read);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sheet.machineId, sheet.roomId]);

  const create = (kind: "generic" | "github") =>
    act.go(async () => {
      const made = await local.createHook({ ...ref, hook: { roomId: sheet.roomId, name: name.trim(), kind } });
      setShown(made);
      setName("");
      await read();
    });
  const renew = (h: Hook) =>
    act.go(async () => {
      setShown(await local.renewHookSecret({ ...ref, hookId: h.hookId }));
      await read();
    });
  const test = async (h: Hook) => {
    setTests((x) => ({ ...x, [h.hookId]: "running" }));
    try {
      const r = await local.testHook({ ...ref, hookId: h.hookId });
      setTests((x) => ({ ...x, [h.hookId]: { ok: r.ok, ms: r.latencyMs, why: r.problem } }));
    } catch (e) {
      setTests((x) => ({ ...x, [h.hookId]: { ok: false, ms: 0, why: errorText(e) } }));
    }
    await read().catch(() => {});
  };
  // Asked in place, so the sheet and a token just shown stay (工单 #291 #5).
  const remove = (h: Hook) =>
    act.go(async () => {
      await local.deleteHook({ ...ref, hookId: h.hookId });
      st.show(t("hooks.deleted", { name: h.name }));
      await read();
    });

  return (
    <>
      <h3 id="sheet-title">{t("hooks.title", { name: sheet.name })}</h3>
      <p className="sub">{t("hooks.sub")}</p>
      <Unfold show={!!shown}>
        {shown && <div className="hook-secret" role="status">
          <b>{t(shown.hook?.kind === "github" ? "hooks.secretOnceGitHub" : "hooks.secretOnce", { name: shown.hook?.name ?? "" })}</b>
          <div className="wk-kv" role="list">
            <div role="listitem"><span>{t("hooks.url")}</span><b className="mono sel-text">{shown.hook?.url}</b></div>
            <div role="listitem"><span>{t(shown.hook?.kind === "github" ? "hooks.secret" : "hooks.token")}</span><b className="mono sel-text">{shown.secret}</b></div>
          </div>
          <div className="hook-acts">
            <Copy text={shown.hook?.url ?? ""} label={t("hooks.copyURL")} />
            <Copy text={shown.secret} label={t(shown.hook?.kind === "github" ? "hooks.copySecret" : "hooks.copyToken")} onCopied={() => setCopied(true)} />
            {shown.hook?.kind !== "github" && shown.hook && <Copy text={curlFor(shown.hook, shown.secret)} label={t("hooks.copyCurl")} onCopied={() => setCopied(true)} />}
          </div>
          <p className="fdesc">{t(shown.hook?.kind === "github" ? "hooks.gitHubHow" : "hooks.genericHow")}</p>
        </div>}
      </Unfold>
      {hooks && hooks.length === 0 && <p className="fdesc">{t("hooks.none")}</p>}
      {hooks?.map((h) => {
        const r = tests[h.hookId];
        const at = dateOf(h.secretAt);
        return (
          <div key={h.hookId} className="hook-card" role="group" aria-label={h.name}>
            <div className="fhead">
              {h.name} · {h.kind === "github" ? "GitHub" : t("hooks.generic")}
            </div>
            <div className="wk-kv" role="list">
              <div role="listitem"><span>{t("hooks.url")}</span><b className="mono sel-text">{h.url}</b></div>
              <div role="listitem">
                <span>{t(h.kind === "github" ? "hooks.secret" : "hooks.token")}</span>
                <b>{t("hooks.secretState", { hint: h.secretHint, ago: at ? agoText(at, now) : "" })}</b>
              </div>
            </div>
            <div className="hook-acts">
              <Copy text={h.url} label={t("hooks.copyURL")} />
              <button type="button" className="btn sm" disabled={r === "running"} onClick={() => void test(h)}>
                {r === "running" ? t("hooks.testing") : t("hooks.test")}
              </button>
              {/* The old token stops at once: asked first (工单 #291 #13). */}
              <ConfirmInline className="btn sm" disabled={act.busy} label={t("hooks.renew")} ask={t("hooks.renewAsk", { name: h.name })} confirm={t("hooks.renew")} run={() => renew(h)} />
              <ConfirmInline className="btn sm destructive" disabled={act.busy} label={t("hooks.delete")} ask={`${t("hooks.deleteTitle", { name: h.name })} ${t("hooks.deleteMessage")}`} confirm={t("hooks.deleteButton")} run={() => remove(h)} />
            </div>
            {r && r !== "running" && (
              <p className={r.ok ? "hook-test ok" : "hook-test bad"} role="status">
                <Icon name={r.ok ? "check" : "alert"} className="sm" />
                {r.ok ? t("hooks.testOK", { ms: r.ms }) : t("hooks.testFailed", { why: r.why })}
              </p>
            )}
            {h.problem && <p className="fdesc">{t("hooks.problem", { why: h.problem })}</p>}
            {h.deliveries.length > 0 && (
              <>
                <div className="fhead">{t("hooks.deliveries")}</div>
                <div className="fgroup" role="list">
                  {h.deliveries.map((d) => <Delivery key={d.receiptId} d={d} now={now} />)}
                </div>
              </>
            )}
          </div>
        );
      })}
      <div className="fhead">{t("hooks.new")}</div>
      <input className="field" value={name} maxLength={60} placeholder={t("hooks.namePlaceholder")} aria-label={t("hooks.name")} onChange={(e) => setName(e.target.value)} />
      <div className="hook-acts">
        <button type="button" className="btn sm primary" disabled={act.busy} onClick={() => void create("generic")}>{t("hooks.newGeneric")}</button>
        <button type="button" className="btn sm" disabled={act.busy} onClick={() => void create("github")}>{t("hooks.newGitHub")}</button>
      </div>
      <p className="fdesc">{t("hooks.external")}</p>
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={close}>{t("close")}</button>
      </div>
    </>
  );
}

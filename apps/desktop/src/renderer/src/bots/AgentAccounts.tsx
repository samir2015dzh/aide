import { useRef, useState } from "react";
import { CopyButton } from "../components";
import { useTranslation } from "react-i18next";
import { codingAgentTitle } from "@aide/core";
import { AgentAccountSignIn, AgentLoginState, type AgentAccount, type AgentStatus } from "@aide/proto/machine";
import type { Machine } from "@aide/proto/local";
import { local } from "../api";
import { accountName, UsageLine, usageText } from "../AgentList";
import { AgentLogin, SignedInRows } from "../Connections";
import { More, Unfold } from "../Fold";
import { Icon } from "../icons";
import { errorText, useNow, useStore } from "../store";

/** One change to an agent's accounts (ChangeAgentAccountRequest.change). */
type Change =
  | { case: "add"; value: string }
  | { case: "select"; value: string }
  | { case: "remove"; value: string }
  | { case: "rename"; value: { id: string; label: string } };

/**
 * A coding agent's accounts on its machine (工单 #191, docs/agent-accounts.md): the system default (its normal folder)
 * and those the owner added, each only a folder Aide made that the agent keeps its own sign-in in. The one chosen is
 * what new sessions, its checks, its sign-in from here, its models and its plan usage go with; running sessions keep
 * theirs. Adding one makes its folder and starts the agent's own sign-in to it (Codex: the command to run there, as
 * Aide doesn't sign Codex in); removing one deletes that folder and nothing else. Aide never copies a login.
 *
 * One section with the account it is signed in to now, and switching that (工单 #238): both are "its account". An older
 * machine lists no accounts: only that.
 */
export function AgentAccounts({ m, a }: { m: Machine; a: AgentStatus }) {
  const { t } = useTranslation("common");
  const st = useStore();
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const name = codingAgentTitle(a.name);
  const change = (c: Change) => local.changeMachineAgentAccount({ machineId: m.machineId, change: { agent: a.name, change: c } });
  const run = (p: Promise<unknown>, done: string) => {
    setBusy(true);
    setError("");
    return p.then(
      () => st.show(done),
      (e) => setError(errorText(e)),
    ).finally(() => setBusy(false));
  };
  const add = () => {
    const l = label.trim();
    if (!l) return;
    run(
      change({ case: "add", value: l }).then((res) => {
        setLabel("");
        // Signing in to it now: its folder is empty until the agent writes its sign-in there.
        if (a.name !== "codex" && res.account) return local.startMachineAgentLogin({ machineId: m.machineId, agent: a.name, account: res.account.id });
      }),
      t("accounts.added", { label: l }),
    );
  };
  const choose = (x: AgentAccount) => run(change({ case: "select", value: x.id }), t("accounts.selected", { label: x.id ? x.label : t("accounts.default"), agent: name }));
  return (
    <section aria-label={t("accounts.title")}>
      <div className="bot-sec-h">{t("accounts.title")}</div>
      <div className="fgroup">
        <SignedInRows m={m} a={a} />
        {a.accounts.length > 0 && (
          <div className="frow">
            <More line={t("accounts.short")}>
              <p>{t("accounts.means", { agent: name, variable: a.accountVariable })}</p>
              <p>{t("accounts.never", { agent: name })}</p>
            </More>
          </div>
        )}
        {a.accounts.map((x) => (
          <AccountRow key={x.id || "default"} m={m} a={a} x={x} busy={busy} choose={() => choose(x)} run={run} change={change} />
        ))}
        {a.accounts.length > 0 && (
          <form className="frow acct-add" onSubmit={(e) => (e.preventDefault(), add())}>
            <input className="field" aria-label={t("accounts.label")} placeholder={t("accounts.labelPlaceholder")} value={label} maxLength={40} onChange={(e) => setLabel(e.target.value)} />
            <button className="btn sm primary" type="submit" disabled={busy || !label.trim() || !(m.online || m.local)}>
              {t("accounts.add")}
            </button>
          </form>
        )}
        {error && (
          <div className="frow">
            <span className="err" role="alert">{error}</span>
          </div>
        )}
      </div>
    </section>
  );
}

function AccountRow({ m, a, x, busy, choose, run, change }: {
  m: Machine; a: AgentStatus; x: AgentAccount; busy: boolean; choose: () => void;
  run: (p: Promise<unknown>, done: string) => Promise<unknown>; change: (c: Change) => Promise<unknown>;
}) {
  const { t } = useTranslation("common");
  const tf = useTranslation("firstrun").t;
  const now = useNow(30_000);
  const st = useStore();
  const [renaming, setRenaming] = useState("");
  const [editing, setEditing] = useState(false);
  // Cancelled (its button, or Esc in it: 工单 #291 #55), the focus goes back to the pencil.
  const pen = useRef<HTMLButtonElement>(null);
  const cancel = () => {
    setEditing(false);
    requestAnimationFrame(() => pen.current?.focus());
  };
  const active = a.activeAccount === x.id;
  const label = x.id ? x.label : t("accounts.default");
  const name = codingAgentTitle(a.name);
  const signIn = {
    [AgentAccountSignIn.SIGNED_IN]: t("accounts.signedIn"),
    [AgentAccountSignIn.SIGNED_OUT]: t("accounts.signedOut"),
    [AgentAccountSignIn.UNCONFIRMED]: t("accounts.unconfirmed"),
    [AgentAccountSignIn.UNSPECIFIED]: t("accounts.unchecked"),
  }[x.signIn];
  const loginWaiting = a.login?.state === AgentLoginState.WAITING && a.login.account === x.id;
  const canLogin = a.name !== "codex" && !!x.id && x.signIn !== AgentAccountSignIn.SIGNED_IN;
  const remove = () =>
    st.set({
      sheet: {
        kind: "confirm",
        title: t("accounts.removeTitle", { label }),
        message: t("accounts.removeMessage", { agent: name, dir: x.dir }),
        button: t("accounts.removeButton"),
        run: () => change({ case: "remove", value: x.id }),
        done: t("accounts.removed", { label }),
      },
    });
  const rename = () => {
    const l = renaming.trim();
    if (!l) return;
    run(change({ case: "rename", value: { id: x.id, label: l } }), t("accounts.renamed", { label: l })).then(() => setEditing(false));
  };
  return (
    <div className="frow acct-row col" role="group" aria-label={t("accounts.rowLabel", { label })} data-active={active || undefined}>
      <div className="acct-head">
        <label className="acct-pick">
          {/* The app's one round check, never the browser's radio (C 桌面勾选). */}
          <button type="button" role="radio" className={`chk ${active ? "on" : ""}`} aria-checked={active} disabled={busy || !(m.online || m.local)} onClick={() => !active && choose()} aria-label={t("accounts.use", { label })}>
            {active && <Icon name="check" className="sm" />}
          </button>
          <span className="acct-t">
            <b>{label}</b>
            <span className="muted">
              {[active ? t("accounts.inUse") : "", signIn].filter(Boolean).join(" · ")}
            </span>
          </span>
        </label>
        {x.id && !editing && (
          <button ref={pen} className="tb" title={t("accounts.rename", { label })} aria-label={t("accounts.rename", { label })} onClick={() => (setRenaming(x.label), setEditing(true))}>
            <Icon name="edit" />
          </button>
        )}
        {x.id && !active && (
          <button className="btn sm" disabled={busy} onClick={remove}>{t("accounts.remove")}</button>
        )}
      </div>
      <Unfold show={editing}>
        <form
          className="acct-rename"
          onSubmit={(e) => (e.preventDefault(), rename())}
          onKeyDown={(e) => e.key === "Escape" && !e.nativeEvent.isComposing && (e.preventDefault(), e.stopPropagation(), cancel())}
        >
          <input className="field" aria-label={t("accounts.newLabel", { label })} value={renaming} maxLength={40} onChange={(e) => setRenaming(e.target.value)} autoFocus />
          <button className="btn sm primary" type="submit" disabled={busy || !renaming.trim()}>{t("accounts.save")}</button>
          <button className="btn sm" type="button" onClick={cancel}>{t("accounts.cancel")}</button>
        </form>
      </Unfold>
      {/* Its own name and usage, read only (工单 #294). */}
      {accountName(a.name, x, t) && <span className="mono acct-as">{accountName(a.name, x, t)}</span>}
      {x.noUsage ? (
        <span className="mono acct-use">{t("accounts.noUsage")}</span>
      ) : (
        // The one in use whose usage could not be read: said, with why, in 套餐用量 above, not here again.
        usageText(x, tf, now) &&
        !(active && !x.usage?.windows.length) && (
          <span className="acct-use">
            <UsageLine a={x} now={now} />
          </span>
        )
      )}
      {x.dir && <span className="muted mono acct-dir">{x.dir}</span>}
      {x.loginCommand && x.signIn !== AgentAccountSignIn.SIGNED_IN && (
        <div className="acct-cmd">
          <span className="muted">{t("accounts.commandNote", { where: m.local ? t("conn.thisComputer") : m.machineName })}</span>
          <code className="am-chip sel-text conn-login-url">{x.loginCommand}</code>
          <CopyButton icon={false} text={x.loginCommand} label={t("conn.loginCopy")} />
        </div>
      )}
      {(canLogin || loginWaiting) && <AgentLogin m={m} agent={a.name} account={x.id} waiting={loginWaiting} />}
    </div>
  );
}

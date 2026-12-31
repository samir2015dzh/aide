import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Device, LocalCLI } from "@aide/proto/local";
import { deviceKind, platformTitle } from "@aide/core";
import { DeviceFace } from "@aide/ui";
import { Unfold } from "../Fold";
import { local } from "../api";
import { herDataLeft } from "../herLegacy";
import { Icon } from "../icons";
import { errorText, useStore } from "../store";
import { focusNextEmpty, PasswordInput } from "../components";
import { againDiffers } from "../passwords";
import { copy, More, SRow, type Ask } from "./common";

/**
 * Account & Devices: who this computer belongs to and where it connects,
 * the account every device, machine and agent logs in with (docs/accounts.md
 * §4), the devices logged in (any signs out another), and leaving.
 * Addresses and commands are folded under Advanced.
 */
export function Account({ ask }: { ask: (a: Ask) => void }) {
  const { t } = useTranslation("settings");
  const st = useStore();
  const s = st.status;
  if (s?.machineOnly) return <MachineAccount />;
  const user = window.aide?.userName || "—";
  const relay = s?.relayUrl ?? "";
  const host = URL.canParse(relay) ? new URL(relay).host : relay;
  const account = s?.account ?? "";
  const removeDevice = (d: Device) => {
    // Its own machine goes with it, and data Her left there, from before Aide dropped her, can go too.
    const m = st.machines.find((x) => x.machineId === d.machineId);
    st.set({
      sheet: {
        kind: "confirm",
        title: t("removeDeviceTitle", { name: d.label }),
        message: t("account.removeDeviceMessage"),
        button: t("removeDeviceButton"),
        run: (eraseHer) => local.removeDevice({ keyId: d.keyId, eraseHer }),
        done: t("removed", { name: d.label }),
        herData: m && herDataLeft(m) ? { name: m.machineName, offline: !m.online } : undefined,
      },
    });
  };
  const leave = () =>
    s?.removed
      ? st.set({
          sheet: {
            kind: "confirm",
            title: t("account.signOutTitle"),
            message: t("account.signOutRemovedMessage"),
            button: t("account.signOutButton"),
            run: async () => {
              await local.leave({});
              window.close();
            },
          },
        })
      : ask({
          title: t("account.signOutTitle"),
          message: t("account.signOutFirstMessage"),
        });
  return (
    <div className="form">
      <div className="dhero">
        <DeviceFace kind="person" size={56} />
        <div>
          <b>{user}</b>
          <span>
            {/* The server's address is where it is used (signing a new device in, below) and under Advanced, not here too (工单 #140 P30). */}
            {t("account.ownServerShort")}
            {s && !s.relayConnected && <span className="warn"> · {t("account.notConnected")}</span>}
          </span>
        </div>
      </div>
      <div>
        <div className="fhead">{t("account.devices")}</div>
        <div className="fgroup" role="list" aria-label={t("account.devices")}>
          {st.devices.map((d) => {
            // 与概览 / 机器页同源读取机器在线状态（#135 P08），避免设备页与机器页状态打架
            const linked = d.machineId ? st.machines.find((m) => m.machineId === d.machineId) : undefined;
            const online = linked ? (linked.online || linked.local) : d.machineOnline;
            return (
              <div className="frow" role="listitem" key={d.keyId}>
                <DeviceFace kind={deviceKind(d.platform)} size={36} />
                <div className="ft">
                  <div className="fn">
                    {d.label}
                    {d.thisDevice && <span className="faint"> {t("thisMac")}</span>}
                  </div>
                  <div className="fdesc">
                    {platformTitle(d.platform)}
                    {d.machineId && (
                      <>
                        {" · "}
                        <i className={`dotc ${online ? "on" : ""}`} aria-hidden="true" />{" "}
                        {t("account.alsoMachine", { status: t(online ? "online" : "offline") })}
                      </>
                    )}
                  </div>
                </div>
                {/* This one signs out with 退出登录 below, once: said here, not a second button (工单 #140 P30). */}
                {d.thisDevice ? (
                  <span className="fdesc">{t("account.thisDeviceSignOut")}</span>
                ) : (
                  <button className="btn sm danger" onClick={() => removeDevice(d)}>{t("account.signOutDevice")}</button>
                )}
              </div>
            );
          })}
          <div className="frow">
            <button className="link" onClick={() => st.set({ sheet: { kind: "addDevice" } })}>{t("account.addDevice")}</button>
          </div>
        </div>
        <p className="set-note">{t("account.devicesNote")}</p>
        {s && <AccountLogin />}
        {s && !s.removed && <LocalCLIRow />}
      </div>
      <More label={t("account.advanced")}>
        <div className="fgroup">
          <div className="frow">
            <span className="fl">{t("account.relay")}</span>
            <span className="fv">
              {host || "—"} <i className={`dotc ${s?.relayConnected ? "on" : "warn"}`} />
              {t(s?.relayConnected ? "account.connected" : "account.notConnected")}
            </span>
          </div>
          <CopyRow k={t("account.ownerId")} text={s?.ownerId ?? ""} />
          {relay && account && <CopyRow k={t("account.addMachine")} text={`aided login ${relay} --account ${account}`} />}
          {relay && account && <CopyRow k={t("account.agentLogin")} text={`aide auth login ${relay} --account ${account}`} />}
          {s?.mcpUrl && <CopyRow k={t("account.mcpUrl")} text={s.mcpUrl} />}
        </div>
      </More>
      <div className="fgroup">
        <button className="frow act danger" onClick={leave}>{t("account.signOut")}</button>
        {s && !s.removed && (
          <button className="frow act danger" onClick={() => st.set({ sheet: { kind: "erase" } })}>{t("account.eraseAll")}</button>
        )}
      </div>
    </div>
  );
}

/**
 * A machine only's account: whose it is and where it connects, folded its
 * owner id; it has no devices to list. It can become one of the owner's
 * devices too (logging in again, in the main window), or leave.
 */
function MachineAccount() {
  const { t } = useTranslation("settings");
  const { t: f } = useTranslation("firstrun");
  const st = useStore();
  const s = st.status!;
  const user = window.aide?.userName || "—";
  const host = URL.canParse(s.relayUrl) ? new URL(s.relayUrl).host : s.relayUrl;
  const leave = () =>
    st.set({
      sheet: {
        kind: "confirm",
        title: f("machineOnly.leaveTitle"),
        message: f("machineOnly.leaveMessage"),
        button: f("machineOnly.leaveButton"),
        run: async () => {
          await local.leave({});
          window.close();
        },
      },
    });
  return (
    <div className="form">
      <div className="dhero">
        <DeviceFace kind="person" size={56} />
        <div>
          <b>{user}</b>
          <span>
            {t("account.ownServerShort")}
            {!s.relayConnected && <span className="warn"> · {t("account.notConnected")}</span>}
          </span>
        </div>
      </div>
      <p className="set-note">{t("account.machineOnlyNote")}</p>
      <More label={t("account.advanced")}>
        <div className="fgroup">
          <div className="frow">
            <span className="fl">{t("account.relay")}</span>
            <span className="fv">
              {host || "—"} <i className={`dotc ${s.relayConnected ? "on" : "warn"}`} />
              {t(s.relayConnected ? "account.connected" : "account.notConnected")}
            </span>
          </div>
          <CopyRow k={t("account.ownerId")} text={s.ownerId} />
        </div>
      </More>
      <div className="fgroup">
        <button className="frow act" onClick={() => (window.aide?.showUpgrade(), window.close())}>{f("machineOnly.upgrade")}</button>
      </div>
      <div className="fgroup">
        <button className="frow act danger" onClick={leave}>{f("machineOnly.leave")}</button>
      </div>
    </div>
  );
}

type LoginForm = { kind: "change" | "off" | "on" | "convert"; current: string; account: string; password: string; again: string };

/**
 * The account (docs/accounts.md §4): its name and password change with the
 * current password, and a new one signs out every other device and every
 * agent; logging in can be turned off (and on again). A password login from
 * before accounts is converted here, with its password.
 */
function AccountLogin() {
  const { t } = useTranslation("settings");
  const st = useStore();
  const [info, setInfo] = useState<{ account: string; server: string; convert: boolean; off: boolean }>();
  const [form, setForm] = useState<LoginForm | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // Not read yet, or not readable: the block says so, with a retry, instead of not being there (工单 #291 #18).
  const [readErr, setReadErr] = useState("");
  const load = () =>
    local.getLogin({}).then(
      (r) => (setReadErr(""), setInfo({ account: r.account, server: r.server, convert: r.convert, off: r.off })),
      (e) => setReadErr(errorText(e)),
    );
  useEffect(() => {
    load();
  }, []);
  if (!info) return <Reading title={t("account.login.title")} error={readErr} retry={() => (setReadErr(""), void load())} />;
  const open = (kind: LoginForm["kind"]) => (setError(""), setForm({ kind, current: "", account: info.account, password: "", again: "" }));
  const save = async () => {
    if (!form) return;
    const change = form.kind === "change";
    if (change && form.password !== form.again) return setError(t("account.login.mismatch"));
    setBusy(true);
    setError("");
    try {
      const r = await local.setLogin({
        currentPassword: form.current,
        account: change && form.account.trim() !== info.account ? form.account.trim() : "",
        newPassword: change ? form.password : "",
        off: form.kind === "off" || (form.kind !== "on" && info.off),
      });
      setForm(null);
      st.show(
        form.kind === "off" ? t("account.login.offDone")
        : form.kind === "on" ? t("account.login.onDone")
        : form.kind === "convert" ? t("account.login.converted")
        : r.signedOut > 0 ? t("account.login.changed", { count: r.signedOut })
        : t("account.login.saved"),
      );
      await load();
      st.refresh();
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(false);
  };
  const fields: (keyof Omit<LoginForm, "kind">)[] = form?.kind === "change" ? ["current", "account", "password", "again"] : ["current"];
  // Said as typed, red and read out, not only on Save in the warning's orange (工单 #291 #41).
  const said = error || (form?.kind === "change" && againDiffers(form.password, form.again) ? t("account.login.mismatch") : "");
  return (
    <div>
      <div className="fhead">{t("account.login.title")}</div>
      <div className="fgroup">
        <Unfold show={!form}>
          <SRow
            title={info.convert ? t("account.login.convertTitle") : t("account.login.account", { account: info.account })}
            desc={info.convert ? t("account.login.convertDesc") : info.off ? t("account.login.offDesc") : t("account.login.onDesc", { server: info.server })}
          >
            {info.convert ? (
              <button className="btn sm primary" onClick={() => open("convert")}>
                {t("account.login.convert")}
              </button>
            ) : (
              <>
                <button className="btn sm" onClick={() => open("change")}>
                  {t("account.login.change")}
                </button>
                <button className={`btn sm ${info.off ? "" : "danger"}`} onClick={() => open(info.off ? "on" : "off")}>
                  {info.off ? t("account.login.turnOn") : t("account.login.turnOff")}
                </button>
              </>
            )}
          </SRow>
        </Unfold>
        <Unfold show={!!form}>
          {form && <form
            className="pw-form"
            // Return before it's complete goes on to the next field still needed (工单 #291 #41).
            onSubmit={(e) => {
              e.preventDefault();
              if (busy) return;
              const moved = focusNextEmpty(e.currentTarget, (i) => i.id === "pw-password" || (i.id === "pw-again" && !form.password));
              if (!moved) void save();
            }}
            // Escape leaves the form, as its Cancel does, and not the Settings window (工单 #291 #2).
            onKeyDown={(e) => e.key === "Escape" && !busy && (e.preventDefault(), setForm(null))}
          >
            {fields.map((k) => (
              <div className="frow" key={k}>
                <label className="fl" htmlFor={`pw-${k}`}>
                  {t(`account.login.field.${k}`)}
                </label>
                <span className="fv">
                  {k === "account" ? (
                    <input
                      id={`pw-${k}`}
                      className="field"
                      type="text"
                      autoComplete="username"
                      value={form[k]}
                      disabled={busy}
                      onChange={(e) => (setError(""), setForm({ ...form, [k]: e.target.value }))}
                    />
                  ) : (
                    <PasswordInput
                      id={`pw-${k}`}
                      className="field"
                      autoComplete={k === "current" ? "current-password" : "new-password"}
                      value={form[k]}
                      autoFocus={k === "current"}
                      disabled={busy}
                      aria-invalid={k === "again" && said === t("account.login.mismatch") ? true : undefined}
                      aria-describedby={k === "again" ? "pw-said" : undefined}
                      onChange={(e) => (setError(""), setForm({ ...form, [k]: e.target.value }))}
                    />
                  )}
                </span>
              </div>
            ))}
            <div className="frow">
              <span className="fdesc" id="pw-said">{said ? <span className="f-err" role="alert">{said}</span> : t(`account.login.${form.kind}Note`)}</span>
              <span className="fv">
                <button type="button" className="btn sm" disabled={busy} onClick={() => setForm(null)}>
                  {t("cancel")}
                </button>
                <button type="submit" className={`btn sm primary ${form.kind === "off" ? "destructive" : ""}`} disabled={busy || !form.current || (form.kind === "change" && !form.account.trim())}>
                  {t(`account.login.${form.kind}Button`)}
                </button>
              </span>
            </div>
          </form>}
        </Unfold>
      </div>
      <p className="set-note">{t("account.login.cost")}</p>
    </div>
  );
}

/** A block of the page not read yet: its head, then reading, or why it failed with a retry (工单 #291 #18). */
function Reading({ title, error, retry }: { title: string; error: string; retry: () => void }) {
  const { t } = useTranslation("settings");
  return (
    <div>
      <div className="fhead">{title}</div>
      <div className="fgroup">
        {error ? (
          <div className="frow" role="alert">
            <span className="warn">{t("load.failed", { why: error })}</span>
            <button type="button" className="btn sm" onClick={retry}>
              {t("load.retry")}
            </button>
          </div>
        ) : (
          <div className="frow muted">{t("load.reading")}</div>
        )}
      </div>
    </div>
  );
}

function CopyRow({ k, text }: { k: string; text: string }) {
  const { t } = useTranslation("settings");
  const st = useStore();
  return (
    <div className="frow">
      <span className="fl">{k}</span>
      <span className="fv">
        <span className="mono sel-text cut">{text || "—"}</span>
        <button className="btn sm" aria-label={t("copyLabel", { label: k })} disabled={!text} onClick={() => copy(st, text)}>
          <Icon name="copy" />
          {t("copy")}
        </button>
      </span>
    </div>
  );
}

/**
 * This computer's `aide` CLI (work order #39): logged in through this app
 * with one click, no account or password typed again; it is an agent of its
 * own, listed under the same name. Logging it out revokes it; signing this
 * app out leaves it as it is (it says so).
 */
function LocalCLIRow() {
  const { t } = useTranslation("settings");
  const st = useStore();
  const [cli, setCli] = useState<LocalCLI>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // Failed, it says so with a retry (工单 #291 #18); while reading, and with no aide CLI on this computer, nothing (most
  // computers have none: a block that came and went would jump the page).
  const [readErr, setReadErr] = useState("");
  const read = () => local.getLocalCLI({}).then((c) => (setReadErr(""), setCli(c)), (e) => setReadErr(errorText(e)));
  useEffect(() => {
    void read();
  }, []);
  if (!cli) return readErr ? <Reading title={t("account.cli.title")} error={readErr} retry={() => (setReadErr(""), void read())} /> : null;
  if (!cli.found) return null;
  const act = async (out: boolean) => {
    setBusy(true);
    setError("");
    try {
      const r = out ? await local.logOutLocalCLI({}) : await local.logInLocalCLI({});
      setCli(r);
      st.show(out ? t("account.cli.loggedOut") : t("account.cli.loggedIn", { name: r.label }));
      st.refresh();
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(false);
  };
  const title = cli.loggedIn ? (cli.sameOwner ? t("account.cli.signedInAs", { name: cli.label }) : t("account.cli.otherOwner", { name: cli.label })) : t("account.cli.notSignedIn");
  return (
    <div>
      <div className="fhead">{t("account.cli.title")}</div>
      <div className="fgroup">
        <SRow title={title} desc={error ? <span className="warn">{error}</span> : cli.loggedIn ? t("account.cli.outNote") : t("account.cli.inNote")}>
          {cli.loggedIn ? (
            <button className="btn sm danger" disabled={busy} onClick={() => act(true)}>
              {t("account.cli.logOut")}
            </button>
          ) : (
            <button className="btn sm primary" disabled={busy} onClick={() => act(false)}>
              {busy ? t("account.cli.loggingIn") : t("account.cli.logIn")}
            </button>
          )}
        </SRow>
      </div>
    </div>
  );
}

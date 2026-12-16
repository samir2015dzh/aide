import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Mark } from "@aide/ui";
import { newer, releaseNotesURL, type ReleaseNote, type UpdateInfo } from "../../shared/update";
import { Icon } from "./icons";
import { useNow } from "./store";
import "./update.css";

export function useUpdate(): UpdateInfo | undefined {
  const [info, setInfo] = useState<UpdateInfo>();
  useEffect(() => {
    let active = true, received = false;
    const off = window.aide?.onUpdate((i) => { received = true; setInfo(i); });
    window.aide?.getUpdate().then((i) => { if (active && !received) setInfo(i); });
    return () => { active = false; off?.(); };
  }, []);
  return info;
}

/** Quiet, version-scoped reminder above the account; downloading happens silently in the background and never interrupts active sessions (#263). */
export function UpdateReminder() {
  const { t } = useTranslation("updates");
  const info = useUpdate();
  const now = useNow(60_000).getTime();
  const u = info?.update;
  if (!info || !u || (u.state !== "ready" && u.state !== "available" && u.state !== "downloading")) return null;
  if (u.state !== "downloading" && info.snoozedVersion === u.version && info.snoozedUntil > now) return null;
  if (u.state === "downloading") {
    return (
      <button className="update-reminder downloading" onClick={() => window.aide?.openUpdates()}>
        <span className="upd-dl" aria-hidden="true">
          <svg className="upd-dl-ring" viewBox="0 0 28 28"><circle className="upd-dl-track" cx="14" cy="14" r="12" /><circle className="upd-dl-arc" cx="14" cy="14" r="12" /></svg>
          <Icon name="arrowD" />
        </span>
        <span><b>{t("downloading", { version: u.version })}</b><small>{t("background")}</small></span>
      </button>
    );
  }
  return (
    <div className="update-reminder-row">
      <button className="update-reminder" onClick={() => window.aide?.openUpdates()}>
        <Icon name="arrowD" />
        <span><b>{t(u.state === "ready" ? "ready" : "available")}</b><small>{t("version", { version: u.version })}</small></span>
        <Icon name="chevR" />
      </button>
      {u.state === "ready" && (
        <button className="btn sm primary update-install-now" onClick={() => window.aide?.installUpdate()}>
          {t("restart")}
        </button>
      )}
    </div>
  );
}

function ReleaseSummary({ note }: { note: ReleaseNote }) {
  const { t, i18n } = useTranslation("updates");
  const summary = note.summary[i18n.language === "zh-CN" ? "zh-CN" : "en"];
  return <article className="release-summary">
    <h2>{t("version", { version: note.version })}</h2>
    {(["improvements", "fixes"] as const).map((group) => summary[group].length > 0 && <section key={group}>
      <h3>{t(group)}</h3><ul>{summary[group].map((text, i) => <li key={i}>{text}</li>)}</ul>
    </section>)}
  </article>;
}

/** Fit either update window to its intrinsic content, with scrolling for long notes. */
function useUpdateWindowHeight() {
  const content = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const body = content.current;
    const scroll = body?.parentElement;
    const dialog = scroll?.parentElement;
    const title = dialog?.querySelector<HTMLElement>(".update-title");
    const actions = dialog?.querySelector<HTMLElement>(".update-actions");
    if (!body || !scroll || !title || !actions) return;
    let previous = 0;
    const fit = () => {
      const style = getComputedStyle(scroll);
      const height = Math.ceil(title.offsetHeight + body.offsetHeight + actions.offsetHeight + parseFloat(style.paddingTop) + parseFloat(style.paddingBottom));
      if (height !== previous) {
        previous = height;
        window.aide?.updateWindowHeight(height);
      }
    };
    // Measure intrinsic content, so resizing the scroll viewport never feeds back into its height.
    const observer = new ResizeObserver(fit);
    [body, title, actions].forEach((element) => observer.observe(element));
    fit();
    return () => observer.disconnect();
  }, []);
  return content;
}

export function UpdatesWindow() {
  const { t, i18n } = useTranslation("updates");
  const info = useUpdate();
  const content = useUpdateWindowHeight();
  const u = info?.update;
  const state = u?.state ?? "checking";
  const version = u && "version" in u ? u.version : info?.version ?? "";
  const ready = state === "ready";
  const available = state === "available";
  const busy = state === "checking" || state === "downloading";
  const title = state === "error" ? t("errorTitle") : state === "downloading" ? t("downloading", { version }) : t(state);
  const highlights = info?.notes.find((n) => n.version === version);
  const skipped = info?.notes.filter((n) => newer(n.version, info.version) && newer(version, n.version)) ?? [];
  const later = async () => { await window.aide?.snoozeUpdate(); window.close(); };
  return <main className="update-window update-dialog" aria-label={t("title")}>
    <header className="update-title drag">{t("title")}</header>
    <div className="update-scroll"><div className="update-content" ref={content}>
      <div className="update-heading"><Mark size={44} variant={busy ? "wait" : "seq"} /><div>
        <h1 role="status" aria-label={t("status")}>{title}</h1>
        <p>{ready || available || state === "downloading" ? t("transition", { current: info?.version, version }) : t("version", { version: info?.version ?? "" })}</p>
      </div></div>
      {u?.state === "error" ? <div className="update-error">
        <p>{t(`error.${u.reason}`)}</p>
        <details key={u.message}><summary>{t("details")}</summary><pre className="upd-raw">{u.message}</pre></details>
      </div> : <>
        {ready && <p>{t("readyBody", { version })}</p>}
        {available && <p>{t("availableBody", { version })}</p>}
        {state === "downloading" && <><div className="update-progress" role="progressbar" aria-label={t("downloading", { version })} /><p>{t("background")}</p></>}
        {(ready || available || state === "downloading") && <>
          {highlights ? <ReleaseSummary note={highlights} /> : <p className="update-muted">{t("notesMissing")}</p>}
          {skipped.length > 0 && <details className="update-skipped"><summary>{t("intermediate")}</summary>{skipped.map((n) => <ReleaseSummary key={n.version} note={n} />)}</details>}
          {ready && <div className="update-callout"><p>{t("installOnQuit")}</p><small>{t("laterHint")}</small></div>}
        </>}
        {state === "current" && <p className="update-muted">{info?.checkedAt ? t("checkedAt", { time: new Date(info.checkedAt).toLocaleString(i18n.language) }) : t("neverChecked")}</p>}
      </>}
      <div className="update-links">
        <button className="link" onClick={() => window.aide?.openWhatsNew()}>{t("history")}</button>
        <button className="link" onClick={() => window.aide?.openExternal(releaseNotesURL(version))}>{t("browser")} <Icon name="ext" /></button>
      </div>
    </div></div>
    <footer className="update-actions">
      <button className="btn" onClick={ready || available ? later : () => window.close()}>{t(ready || available ? "later" : busy || state === "error" ? "close" : "done")}</button>
      {ready ? <button className="btn primary" onClick={() => window.aide?.installUpdate()}>{t("restart")}</button>
        : available ? <button className="btn primary" onClick={() => window.aide?.downloadUpdate()}>{t("download")}</button>
        : state === "error" || state === "idle" ? <button className="btn primary" onClick={() => window.aide?.checkForUpdates()}>{t(state === "error" ? "retry" : "check")}</button> : null}
    </footer>
  </main>;
}

export function WhatsNewWindow() {
  const { t } = useTranslation("updates");
  const info = useUpdate();
  const content = useUpdateWindowHeight();
  return <main className="update-window update-dialog" aria-label={t("whatsNew")}>
    <header className="update-title drag">{t("whatsNew")}</header>
    <div className="update-scroll"><div className="update-content" ref={content}><h1>{t("whatsNew")}</h1>
      {info?.notes.length ? info.notes.map((n) => <ReleaseSummary key={n.version} note={n} />) : <p>{t("noHistory")}</p>}
      <div className="update-links"><button className="link" onClick={() => window.aide?.openExternal("https://github.com/samir2015dzh/aide/releases")}>{t("fullHistory")} <Icon name="ext" /></button></div>
    </div></div>
    <footer className="update-actions"><button className="btn" onClick={() => window.close()}>{t("done")}</button></footer>
  </main>;
}

export function AboutWindow() {
  const { t } = useTranslation("updates");
  return <main className="update-window about-window" aria-label={t("about")}>
    <header className="update-title drag">{t("about")}</header>
    <div className="update-scroll"><Mark size={64} /><h1>Aide</h1><p>{t("version", { version: window.aide?.version })}</p><p className="update-muted">{t("aboutBody")}</p>
      <div className="update-links"><button className="link" onClick={() => window.aide?.openUpdates(true)}>{t("check")}</button><button className="link" onClick={() => window.aide?.openWhatsNew()}>{t("whatsNew")}</button></div>
    </div>
  </main>;
}

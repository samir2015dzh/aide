import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AgentLogo } from "@aide/ui";
import { Icon } from "./icons";
import { MachineTag } from "./MachineTag";
import { copy } from "./settings/common";
import { useStore } from "./store";

// One skeleton for the four kinds of session page (统一稿 B): Aide's own, DSH's, Claude Code's and Antigravity's. A
// header (back, the agent's face with its state's dot on the corner, the title, "state · model · project" under it with
// whether it is read only or taken over, the machine right after), and a read-only page's footer line; what differs is
// only whether a part is there. Where it works is a click on the line away (it copies the folder), not a line of its own.

/** The way back (统一稿 A): an arrow alone at the far left, its tooltip saying where it goes. */
export function BackButton({ to, onClick }: { to: string; onClick: () => void }) {
  return (
    <button type="button" className="tb back-btn own-back" title={to} aria-label={to} onClick={onClick}>
      <Icon name="chevL" />
    </button>
  );
}

/**
 * A session page's header: `dot` is the state's dot (StatusDot for Aide's sessions, a `dsh-dot` for the others',
 * one palette), drawn on the corner of the agent's face.
 */
export function SessionHead({ agent, dot, title, line, lineTitle, path = "", tag, machineId, back, className = "", children }: {
  agent: string;
  dot: ReactNode;
  title: string;
  /** "state · model · project", what is known of them. */
  line: string;
  lineTitle?: string;
  /** The folder it works in: in the line's tooltip, and copied by a click on it. */
  path?: string;
  /** Beside the line: 只读, or 接管中 with a way out of it. */
  tag?: ReactNode;
  machineId: string;
  back?: { to: string; onClick: () => void };
  className?: string;
  /** After the machine tag (a quota badge). */
  children?: ReactNode;
}) {
  const { t } = useTranslation("common");
  const st = useStore();
  const tip = lineTitle ?? line;
  return (
    <div className={`shead ${className}`}>
      {back && <BackButton to={back.to} onClick={back.onClick} />}
      <span className="shead-face">
        <AgentLogo agent={agent} size={26} />
        {dot}
      </span>
      <div className="shead-t">
        <div className="ctitle">
          <h2 title={title}>{title}</h2>
        </div>
        {(line || tag) && (
          <div className="shead-l">
            {path ? (
              <button type="button" className="shead-line" title={[tip, path, t("pathCopy")].join("\n")} onClick={() => copy(st, path)}>{line}</button>
            ) : (
              <span className="shead-line" title={tip}>{line}</span>
            )}
            {tag}
          </div>
        )}
      </div>
      <MachineTag machineId={machineId} />
      {children}
    </div>
  );
}

/** Beside a session's state: that it is read only. */
export function ReadOnlyTag() {
  const { t } = useTranslation("common");
  return <span className="ctx-tag">{t("readOnly.tag")}</span>;
}

/** A read-only page's last line, in the message box's place: why, and what can be done instead (`children`). */
export function ReadOnlyFoot({ text, title, children }: { text: string; title?: string; children?: ReactNode }) {
  return (
    <div className="ro-foot" role="note" title={title}>
      <Icon name="lock" className="sm" />
      <span>{text}</span>
      {children}
    </div>
  );
}

/**
 * The turn that runs, in the message box's bar (the owner's ruling, 2026-12-30; it was a bar of its own over the box):
 * how long it has run, or its state in a word, and 打断 when it can be stopped from here. The light along the box's edge
 * says it runs; `word` says it to a screen reader.
 */
export function RunNow({ word, children, onStop, disabled, keys, asks = false }: { word: string; children?: ReactNode; onStop: () => void; disabled?: boolean; keys?: string; /** A question over the box is the turn's own region then. */ asks?: boolean }) {
  const { t } = useTranslation("session");
  return (
    <div className="composer-run" role={asks ? "group" : "region"} aria-label={t("control.label")}>
      <span className="sr-only">{word}</span>
      {children}
      <StopButton onClick={onStop} disabled={disabled} label={t("control.interrupt")} title={keys ? t("control.interruptTitle", { keys }) : undefined} />
    </div>
  );
}

/** 打断, in a red tint. */
export function StopButton({ onClick, disabled, label, keys, title }: { onClick: () => void; disabled?: boolean; label: string; keys?: string; title?: string }) {
  return (
    <button type="button" className="ctl-btn stop" title={title} disabled={disabled} onClick={onClick}>
      <Icon name="stop" />
      {label}
      {keys && <span className="kbd">{keys}</span>}
    </button>
  );
}

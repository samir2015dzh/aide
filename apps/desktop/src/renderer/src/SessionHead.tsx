import type { ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { AgentLogo } from "@aide/ui";
import { Icon } from "./icons";
import { MachineTag } from "./MachineTag";

// One skeleton for the four kinds of session page (统一稿 B): Aide's own, DSH's, Claude Code's and Antigravity's. A
// header (back, the agent's face with its state's dot on the corner, the title, "state · model · project" under it,
// the machine right after), a context strip under it (the folder, and whether it is read only or taken over), the
// run bar over the message box, and a read-only page's footer line; what differs is only whether a part is there.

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
export function SessionHead({ agent, dot, title, line, lineTitle, machineId, back, className = "", children }: {
  agent: string;
  dot: ReactNode;
  title: string;
  /** "state · model · project", what is known of them. */
  line: string;
  lineTitle?: string;
  machineId: string;
  back?: { to: string; onClick: () => void };
  className?: string;
  /** After the machine tag (a quota badge). */
  children?: ReactNode;
}) {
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
        {line && <span className="shead-line" title={lineTitle ?? line}>{line}</span>}
      </div>
      <MachineTag machineId={machineId} />
      {children}
    </div>
  );
}

/** Under the header: where the session works, and a tag (只读, 接管中) when it says something. */
export function ContextStrip({ path, project, tag, tone = "" }: { path: string; project?: string; tag?: string; tone?: "" | "accent" }) {
  if (!path && !project && !tag) return null;
  return (
    <div className="ctx-strip">
      {(path || project) && <Icon name="folder" className="sm" />}
      <span className="ctx-path mono sel-text" title={path}>{[project, path].filter(Boolean).join(" · ")}</span>
      {tag && <span className={`ctx-tag ${tone}`}>{tag}</span>}
    </div>
  );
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
 * The run bar over the message box while a turn runs (统一稿 B): its state in words, and 打断 when it can be stopped
 * from here; `keys` its shortcut.
 */
export function RunBar({ text, onStop, disabled, keys }: { text: ReactNode; onStop?: () => void; disabled?: boolean; keys?: string }) {
  const { t } = useTranslation("session");
  return (
    <div className="runbar">
      <span className="sdot r" aria-hidden="true" />
      <span className="runbar-t">{text}</span>
      {onStop && <StopButton onClick={onStop} disabled={disabled} label={t("control.interrupt")} keys={keys} title={keys ? t("control.interruptTitle", { keys }) : undefined} />}
    </div>
  );
}

/** 打断, in the run bar's red tint. */
export function StopButton({ onClick, disabled, label, keys, title }: { onClick: () => void; disabled?: boolean; label: string; keys?: string; title?: string }) {
  return (
    <button type="button" className="ctl-btn stop" title={title} disabled={disabled} onClick={onClick}>
      <Icon name="stop" />
      {label}
      {keys && <span className="kbd">{keys}</span>}
    </button>
  );
}

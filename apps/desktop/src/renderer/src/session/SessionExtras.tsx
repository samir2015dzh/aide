import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { codingAgentTitle, dateOf, displayTitle, durationText } from "@aide/core";
import type { Persona } from "@aide/proto/identity";
import type { ChatCommand } from "@aide/proto/local";
import { AutomationSchedule_Kind } from "@aide/proto/machine";
import type { AgentTodo, Session, SessionEvent } from "@aide/proto/session";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { Icon } from "../icons";
import { machineName } from "../Sidebar";
import { errorText, useStore, type Store } from "../store";

/** Restarts the underlying coding-agent process in place without clearing session history or unsent draft (#258). */
export async function restartSessionEngine(st: Store, s: Session): Promise<boolean> {
  try {
    const res = await local.restartSession({ sessionId: s.sessionId });
    const prev = res.previousPid ? String(res.previousPid) : "-";
    const next = res.newPid ? String(res.newPid) : "-";
    st.show(i18n.t("session:extras.restarted", { prev, next }));
    return true;
  } catch (e) {
    st.show(errorText(e));
    return false;
  }
}

/** Quota burn-rate and exhaustion ETA badge in the session toolbar (#265). */
export function QuotaBadge({ s }: { s: Session }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const machine = st.machines.find((m) => m.machineId === s.machineId);
  const agent = machine?.status?.agents.find((a) => a.name === s.agent);
  const windows = agent?.usage?.windows ?? [];
  const top = useMemo(() => {
    if (windows.length === 0) return undefined;
    return [...windows].sort((a, b) => b.utilization - a.utilization)[0];
  }, [windows]);
  if (!top) return null;
  const pct = Math.round(top.utilization);
  const burn = top.burnRatePerHour > 0 ? `${top.burnRatePerHour.toFixed(1)}%/h` : "";
  const etaDate = dateOf(top.estimatedExhaustionAt);
  const eta = etaDate ? durationText(Math.max(0, etaDate.getTime() - Date.now())) : "";
  const warn = top.exhaustsBeforeReset || pct >= 85;
  return (
    <button
      type="button"
      className={`tb quota-badge ${warn ? "warn" : ""}`}
      data-testid="session-quota-badge"
      title={t("extras.quotaTitle", { pct, burn: burn || "-", eta: eta || "-" })}
      onClick={() => window.aide?.openSettings("general")}
    >
      <Icon name="clock" className="sm" />
      <span>{pct}%</span>
      {burn && <span className="dim">{burn}</span>}
      {eta && <span className="dim">{t("extras.quotaEta", { eta })}</span>}
    </button>
  );
}

/** Cross-machine session message + attachment forwarding dialog (#263). */
export function ForwardDialog({
  s,
  events,
  onClose,
}: {
  s: Session;
  events: SessionEvent[];
  onClose: () => void;
}) {
  const { t } = useTranslation("session");
  const st = useStore();
  const targets = useMemo(
    () => st.sessions.filter((x) => x.sessionId !== s.sessionId),
    [st.sessions, s.sessionId],
  );
  const latestReply = useMemo(() => {
    for (let i = events.length - 1; i >= 0; i--) {
      const ev = events[i];
      if (ev.kind.case === "agentMessage" && ev.kind.value.text.trim()) {
        return { seq: ev.seq, text: ev.kind.value.text };
      }
      if (ev.kind.case === "userMessage" && ev.kind.value.text.trim()) {
        return { seq: ev.seq, text: ev.kind.value.text };
      }
    }
    return { seq: 0n, text: "" };
  }, [events]);

  const [targetId, setTargetId] = useState(targets[0]?.sessionId ?? "");
  const [text, setText] = useState(latestReply.text);
  const [note, setNote] = useState("");
  const [expectReply, setExpectReply] = useState(true);
  const [includeAttachments, setIncludeAttachments] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!targetId || busy) return;
    setBusy(true);
    setErr("");
    try {
      const res = await local.forwardSessionMessage({
        sourceSessionId: s.sessionId,
        sourceEventSeq: latestReply.seq,
        text: text.trim() === latestReply.text.trim() ? "" : text.trim(),
        targetSessionId: targetId,
        expectReply,
        includeAttachments,
        note: note.trim(),
      });
      st.show(t("extras.forwarded", { count: res.attachmentCount }));
      onClose();
    } catch (e2) {
      setErr(errorText(e2));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ws-modal-backdrop" role="dialog" aria-modal="true" aria-label={t("extras.forwardTitle")}>
      <form className="ws-modal" onSubmit={submit}>
        <div className="ws-modal-head">
          <h3>{t("extras.forwardTitle")}</h3>
          <button type="button" className="tb" onClick={onClose} aria-label={t("extras.close")}>
            <Icon name="x" />
          </button>
        </div>
        <div className="ws-modal-body">
          <label className="ws-field">
            <span>{t("extras.forwardTarget")}</span>
            <select className="field" value={targetId} onChange={(e) => setTargetId(e.target.value)} required>
              {targets.length === 0 && <option value="">{t("extras.forwardNoTargets")}</option>}
              {targets.map((x) => (
                <option key={x.sessionId} value={x.sessionId}>
                  {machineName(st, x.machineId)} · {displayTitle(x)} ({codingAgentTitle(x.agent)})
                </option>
              ))}
            </select>
          </label>
          <label className="ws-field">
            <span>{t("extras.forwardText")}</span>
            <textarea className="field" rows={4} value={text} onChange={(e) => setText(e.target.value)} />
          </label>
          <label className="ws-field">
            <span>{t("extras.forwardNote")}</span>
            <input className="field" value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("extras.forwardNotePlaceholder")} />
          </label>
          <label className="ws-check">
            <input type="checkbox" checked={expectReply} onChange={(e) => setExpectReply(e.target.checked)} />
            <span>{t("extras.forwardExpectReply")}</span>
          </label>
          <label className="ws-check">
            <input type="checkbox" checked={includeAttachments} onChange={(e) => setIncludeAttachments(e.target.checked)} />
            <span>{t("extras.forwardIncludeAttachments")}</span>
          </label>
          {err && <div className="ws-err" role="alert">{err}</div>}
        </div>
        <div className="ws-modal-foot">
          <button type="button" className="btn" onClick={onClose}>{t("extras.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!targetId || busy}>
            {busy ? t("extras.sending") : t("extras.forwardSubmit")}
          </button>
        </div>
      </form>
    </div>
  );
}

/** Cross-engine (and optional cross-machine) handoff dialog (#266 + #250 + #267). */
export function HandoffDialog({ s, onClose }: { s: Session; onClose: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const onlineMachines = useMemo(
    () => st.machines.filter((m) => m.online || m.local || m.machineId === s.machineId),
    [st.machines, s.machineId],
  );
  const [targetMachineId, setTargetMachineId] = useState(s.machineId);
  const targetMachine = st.machines.find((m) => m.machineId === targetMachineId);
  const availableAgents = useMemo(
    () => (targetMachine?.status?.agents ?? []).filter((a) => a.available),
    [targetMachine],
  );
  const [targetAgent, setTargetAgent] = useState(
    () => availableAgents.find((a) => a.name !== s.agent)?.name ?? availableAgents[0]?.name ?? s.agent,
  );
  const [savedAgents, setSavedAgents] = useState<Persona[]>([]);
  const [savedAgentId, setSavedAgentId] = useState("");
  const [goal, setGoal] = useState(displayTitle(s));
  const [completed, setCompleted] = useState("");
  const [remaining, setRemaining] = useState("");
  const [keyFiles, setKeyFiles] = useState("");
  const [userNote, setUserNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  useEffect(() => {
    local.listPersonas({}).then((r) => setSavedAgents(r.personas), () => {});
  }, []);

  useEffect(() => {
    if (!availableAgents.some((a) => a.name === targetAgent)) {
      setTargetAgent(availableAgents.find((a) => a.name !== s.agent)?.name ?? availableAgents[0]?.name ?? "");
    }
  }, [targetMachineId, availableAgents, targetAgent, s.agent]);

  const splitLines = (v: string) => v.split("\n").map((x) => x.trim()).filter(Boolean);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!targetAgent || busy) return;
    setBusy(true);
    setErr("");
    try {
      const res = await local.handoffSession({
        sessionId: s.sessionId,
        targetMachineId: targetMachineId === s.machineId ? "" : targetMachineId,
        targetAgent,
        userNote: userNote.trim(),
        savedAgentId,
        idempotencyKey: crypto.randomUUID(),
        summary: {
          goal: goal.trim(),
          completed: splitLines(completed),
          remaining: splitLines(remaining),
          keyFiles: splitLines(keyFiles),
          workspaceState: "",
          historySummary: "",
          userNote: userNote.trim(),
        },
      });
      st.show(t("extras.handoffDone", { agent: codingAgentTitle(targetAgent) }));
      onClose();
      if (res.targetSession) st.select(res.targetSession.sessionId, res.targetSession);
    } catch (e2) {
      setErr(errorText(e2));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ws-modal-backdrop" role="dialog" aria-modal="true" aria-label={t("extras.handoffTitle")}>
      <form className="ws-modal" onSubmit={submit}>
        <div className="ws-modal-head">
          <h3>{t("extras.handoffTitle")}</h3>
          <button type="button" className="tb" onClick={onClose} aria-label={t("extras.close")}>
            <Icon name="x" />
          </button>
        </div>
        <div className="ws-modal-body">
          <p className="ws-hint">{t("extras.handoffHint")}</p>
          <div className="ws-grid2">
            <label className="ws-field">
              <span>{t("extras.handoffMachine")}</span>
              <select className="field" value={targetMachineId} onChange={(e) => setTargetMachineId(e.target.value)}>
                {onlineMachines.map((m) => (
                  <option key={m.machineId} value={m.machineId}>{m.machineName}</option>
                ))}
              </select>
            </label>
            <label className="ws-field">
              <span>{t("extras.handoffEngine")}</span>
              <select className="field" value={targetAgent} onChange={(e) => setTargetAgent(e.target.value)} required>
                {availableAgents.map((a) => (
                  <option key={a.name} value={a.name}>{codingAgentTitle(a.name)}</option>
                ))}
              </select>
            </label>
          </div>
          {savedAgents.length > 0 && (
            <label className="ws-field">
              <span>{t("extras.handoffSavedAgent")}</span>
              <select
                className="field"
                value={savedAgentId}
                onChange={(e) => {
                  const id = e.target.value;
                  setSavedAgentId(id);
                  const p = savedAgents.find((x) => x.personaId === id);
                  if (p) {
                    if (p.machineId) setTargetMachineId(p.machineId);
                    if (p.agent) setTargetAgent(p.agent);
                  }
                }}
              >
                <option value="">{t("extras.handoffNoSavedAgent")}</option>
                {savedAgents.map((p) => (
                  <option key={p.personaId} value={p.personaId}>
                    {p.name} ({codingAgentTitle(p.agent)})
                  </option>
                ))}
              </select>
            </label>
          )}
          <label className="ws-field">
            <span>{t("extras.handoffGoal")}</span>
            <input className="field" value={goal} onChange={(e) => setGoal(e.target.value)} />
          </label>
          <div className="ws-grid2">
            <label className="ws-field">
              <span>{t("extras.handoffCompleted")}</span>
              <textarea className="field" rows={3} value={completed} onChange={(e) => setCompleted(e.target.value)} placeholder={t("extras.onePerLine")} />
            </label>
            <label className="ws-field">
              <span>{t("extras.handoffRemaining")}</span>
              <textarea className="field" rows={3} value={remaining} onChange={(e) => setRemaining(e.target.value)} placeholder={t("extras.onePerLine")} />
            </label>
          </div>
          <label className="ws-field">
            <span>{t("extras.handoffKeyFiles")}</span>
            <input className="field mono" value={keyFiles} onChange={(e) => setKeyFiles(e.target.value)} placeholder="src/app.ts" />
          </label>
          <label className="ws-field">
            <span>{t("extras.handoffNote")}</span>
            <textarea className="field" rows={2} value={userNote} onChange={(e) => setUserNote(e.target.value)} />
          </label>
          {err && <div className="ws-err" role="alert">{err}</div>}
        </div>
        <div className="ws-modal-foot">
          <button type="button" className="btn" onClick={onClose}>{t("extras.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!targetAgent || busy}>
            {busy ? t("extras.handoffRunning") : t("extras.handoffSubmit")}
          </button>
        </div>
      </form>
    </div>
  );
}

/** Session-scoped Agent Todos panel (#268a). */
export function SessionTodosDrawer({ s, onClose }: { s: Session; onClose: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const [todos, setTodos] = useState<AgentTodo[]>([]);
  const [title, setTitle] = useState("");
  const [note, setNote] = useState("");
  const [loading, setLoading] = useState(true);
  const [err, setErr] = useState("");

  const load = useCallback(() => {
    setLoading(true);
    local
      .listAgentTodos({ machineId: s.machineId, sessionId: s.sessionId, includeDone: true })
      .then((r) => (setTodos(r.todos), setErr("")), (e) => setErr(errorText(e)))
      .finally(() => setLoading(false));
  }, [s.machineId, s.sessionId]);

  useEffect(() => {
    load();
  }, [load]);

  const add = async (e: FormEvent) => {
    e.preventDefault();
    if (!title.trim()) return;
    try {
      await local.upsertAgentTodo({
        machineId: s.machineId,
        todo: { todoId: "", sessionId: s.sessionId, title: title.trim(), note: note.trim(), done: false, createdBy: "owner" },
      });
      setTitle("");
      setNote("");
      load();
    } catch (e2) {
      st.show(errorText(e2));
    }
  };

  const toggle = async (item: AgentTodo) => {
    try {
      await local.upsertAgentTodo({
        machineId: s.machineId,
        todo: { todoId: item.todoId, sessionId: item.sessionId, title: item.title, note: item.note, done: !item.done, createdBy: item.createdBy || "owner" },
      });
      load();
    } catch (e2) {
      st.show(errorText(e2));
    }
  };

  const remove = async (todoId: string) => {
    try {
      await local.deleteAgentTodo({ machineId: s.machineId, todoId });
      load();
    } catch (e2) {
      st.show(errorText(e2));
    }
  };

  return (
    <div className="ws-drawer" role="region" aria-label={t("extras.todosTitle")}>
      <div className="ws-modal-head">
        <h3>{t("extras.todosTitle")}</h3>
        <div className="ws-row-actions">
          <button type="button" className="btn sm" onClick={load} disabled={loading}>{t("extras.refresh")}</button>
          <button type="button" className="tb" onClick={onClose} aria-label={t("extras.close")}><Icon name="x" /></button>
        </div>
      </div>
      <form className="ws-todo-form" onSubmit={add}>
        <input className="field" value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("extras.todoAddPlaceholder")} />
        <input className="field" value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("extras.todoNotePlaceholder")} />
        <button type="submit" className="btn sm primary" disabled={!title.trim()}>{t("extras.add")}</button>
      </form>
      {err && <div className="ws-err" role="alert">{err}</div>}
      <div className="ws-todo-list">
        {todos.length === 0 && !loading && <div className="ws-empty">{t("extras.todosEmpty")}</div>}
        {todos.map((item) => (
          <div key={item.todoId} className={`ws-todo-row ${item.done ? "done" : ""}`}>
            <input type="checkbox" checked={item.done} onChange={() => void toggle(item)} aria-label={item.title} />
            <div className="ws-todo-body">
              <div className="ws-todo-title">{item.title}</div>
              {item.note && <div className="ws-todo-note">{item.note}</div>}
              <div className="ws-todo-meta">{item.createdBy === "agent" ? t("extras.todoByAgent") : t("extras.todoByOwner")}</div>
            </div>
            <button type="button" className="tb" onClick={() => void remove(item.todoId)} aria-label={t("extras.delete")}>
              <Icon name="trash" className="sm" />
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}

/** One-shot or recurring scheduled dispatch to current session (#265). */
export function ScheduleMessageDialog({ s, onClose }: { s: Session; onClose: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const defaultLocalIso = () => {
    const d = new Date(Date.now() + 30 * 60_000);
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
  };
  const [name, setName] = useState("");
  const [prompt, setPrompt] = useState("");
  const [kind, setKind] = useState<AutomationSchedule_Kind>(AutomationSchedule_Kind.ONCE);
  const [runAt, setRunAt] = useState(defaultLocalIso);
  const [hour, setHour] = useState(9);
  const [minute, setMinute] = useState(0);
  const [deferWhenOffline, setDeferWhenOffline] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!prompt.trim() || busy) return;
    setBusy(true);
    setErr("");
    try {
      const schedule =
        kind === AutomationSchedule_Kind.ONCE
          ? { kind, minute: 0, hour: 0, weekday: 0, runAt: timestampFromDate(new Date(runAt)) }
          : { kind, minute, hour, weekday: 1 };
      await local.scheduleSessionMessage({
        machineId: s.machineId,
        sessionId: s.sessionId,
        projectId: s.projectId,
        agent: s.agent,
        name: name.trim() || prompt.trim().slice(0, 40),
        prompt: prompt.trim(),
        schedule,
        deferWhenOffline,
        savedAgentId: "",
      });
      st.show(t("extras.scheduled"));
      onClose();
    } catch (e2) {
      setErr(errorText(e2));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ws-modal-backdrop" role="dialog" aria-modal="true" aria-label={t("extras.scheduleTitle")}>
      <form className="ws-modal" onSubmit={submit}>
        <div className="ws-modal-head">
          <h3>{t("extras.scheduleTitle")}</h3>
          <button type="button" className="tb" onClick={onClose} aria-label={t("extras.close")}><Icon name="x" /></button>
        </div>
        <div className="ws-modal-body">
          <label className="ws-field">
            <span>{t("extras.scheduleName")}</span>
            <input className="field" value={name} onChange={(e) => setName(e.target.value)} placeholder={t("extras.scheduleNamePlaceholder")} />
          </label>
          <label className="ws-field">
            <span>{t("extras.schedulePrompt")}</span>
            <textarea className="field" rows={3} value={prompt} onChange={(e) => setPrompt(e.target.value)} required />
          </label>
          <div className="ws-grid2">
            <label className="ws-field">
              <span>{t("extras.scheduleKind")}</span>
              <select className="field" value={kind} onChange={(e) => setKind(Number(e.target.value) as AutomationSchedule_Kind)}>
                <option value={AutomationSchedule_Kind.ONCE}>{t("extras.scheduleOnce")}</option>
                <option value={AutomationSchedule_Kind.DAILY}>{t("extras.scheduleDaily")}</option>
                <option value={AutomationSchedule_Kind.WEEKDAYS}>{t("extras.scheduleWeekdays")}</option>
                <option value={AutomationSchedule_Kind.HOURLY}>{t("extras.scheduleHourly")}</option>
              </select>
            </label>
            {kind === AutomationSchedule_Kind.ONCE ? (
              <label className="ws-field">
                <span>{t("extras.scheduleRunAt")}</span>
                <input className="field" type="datetime-local" value={runAt} onChange={(e) => setRunAt(e.target.value)} required />
              </label>
            ) : (
              <label className="ws-field">
                <span>{t("extras.scheduleTime")}</span>
                <div className="ws-row-actions">
                  <input className="field" type="number" min={0} max={23} value={hour} onChange={(e) => setHour(Number(e.target.value))} style={{ width: 64 }} />
                  <span>:</span>
                  <input className="field" type="number" min={0} max={59} value={minute} onChange={(e) => setMinute(Number(e.target.value))} style={{ width: 64 }} />
                </div>
              </label>
            )}
          </div>
          <label className="ws-check">
            <input type="checkbox" checked={deferWhenOffline} onChange={(e) => setDeferWhenOffline(e.target.checked)} />
            <span>{t("extras.scheduleDeferOffline")}</span>
          </label>
          {err && <div className="ws-err" role="alert">{err}</div>}
        </div>
        <div className="ws-modal-foot">
          <button type="button" className="btn" onClick={onClose}>{t("extras.cancel")}</button>
          <button type="submit" className="btn primary" disabled={!prompt.trim() || busy}>
            {busy ? t("extras.sending") : t("extras.scheduleSubmit")}
          </button>
        </div>
      </form>
    </div>
  );
}

/** Out-of-band Mini Assistant popover on text selection inside session chat (#268b). Zero main-session mutation. */
export function MiniAssistantPopover({ s, containerRef }: { s: Session; containerRef: React.RefObject<HTMLDivElement | null> }) {
  const { t, i18n } = useTranslation("session");
  const [selection, setSelection] = useState<{ text: string; top: number; left: number } | null>(null);
  const [busy, setBusy] = useState(false);
  const [panel, setPanel] = useState<{ action: "explain" | "translate"; selected: string; result: string; meta: string; err: string } | null>(null);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const check = () => {
      const sel = window.getSelection();
      const text = sel?.toString().trim() ?? "";
      if (text.length < 3 || !sel || sel.rangeCount === 0) {
        setSelection(null);
        return;
      }
      const anchor = sel.anchorNode;
      if (!anchor || !el.contains(anchor)) {
        setSelection(null);
        return;
      }
      const parentEl = anchor instanceof Element ? anchor : anchor.parentElement;
      if (parentEl?.closest("textarea, input, .mini-assist-bar, .mini-assist-pop")) return;
      const rect = sel.getRangeAt(0).getBoundingClientRect();
      const box = el.getBoundingClientRect();
      setSelection({
        text: text.slice(0, 1200),
        top: Math.max(8, rect.top - box.top - 36),
        left: Math.max(8, Math.min(box.width - 180, rect.left - box.left)),
      });
    };
    el.addEventListener("mouseup", check);
    return () => el.removeEventListener("mouseup", check);
  }, [containerRef]);

  const run = async (action: "explain" | "translate") => {
    if (!selection || busy) return;
    const selected = selection.text;
    setSelection(null);
    setBusy(true);
    setPanel({ action, selected, result: "", meta: "", err: "" });
    try {
      const targetLanguage = i18n.language.startsWith("zh") ? "zh-CN" : "en";
      const res = await local.runMiniAssistant({
        machineId: s.machineId,
        sessionId: s.sessionId,
        action,
        selectedText: selected,
        targetLanguage,
        contextExcerpt: "",
      });
      setPanel({
        action,
        selected,
        result: res.result,
        meta: [res.agent ? codingAgentTitle(res.agent) : "", res.model, res.millis ? `${res.millis}ms` : ""].filter(Boolean).join(" · "),
        err: "",
      });
    } catch (e) {
      setPanel({ action, selected, result: "", meta: "", err: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {selection && (
        <div className="mini-assist-bar" style={{ top: selection.top, left: selection.left }} role="toolbar" aria-label={t("extras.miniTitle")}>
          <button type="button" className="btn sm" onMouseDown={(e) => e.preventDefault()} onClick={() => void run("explain")}>
            <Icon name="sparkle" className="sm" />
            {t("extras.miniExplain")}
          </button>
          <button type="button" className="btn sm" onMouseDown={(e) => e.preventDefault()} onClick={() => void run("translate")}>
            {t("extras.miniTranslate")}
          </button>
        </div>
      )}
      {panel && (
        <aside className="mini-assist-pop" role="dialog" aria-label={t("extras.miniTitle")}>
          <div className="ws-modal-head">
            <b>
              <Icon name="sparkle" className="sm" />{" "}
              {panel.action === "explain" ? t("extras.miniExplain") : t("extras.miniTranslate")}
            </b>
            <button type="button" className="tb" onClick={() => setPanel(null)} aria-label={t("extras.close")}>
              <Icon name="x" />
            </button>
          </div>
          <div className="mini-assist-quote">{panel.selected}</div>
          <div className="mini-assist-body">
            {busy ? <span className="dim">{t("extras.miniLoading")}</span> : panel.err ? <span className="ws-err">{panel.err}</span> : panel.result}
          </div>
          <div className="mini-assist-foot">
            <span className="dim">{panel.meta || t("extras.miniNoHistory")}</span>
            {panel.result && (
              <button type="button" className="btn sm" onClick={() => void navigator.clipboard.writeText(panel.result)}>
                {t("extras.copy")}
              </button>
            )}
          </div>
        </aside>
      )}
    </>
  );
}

/** Loads account-scoped Chat Commands for composer chips & slash palette (#268c). */
export function useChatCommands(projectId: string): { commands: ChatCommand[]; reload: () => void } {
  const [commands, setCommands] = useState<ChatCommand[]>([]);
  const reload = useCallback(() => {
    local.listChatCommands({ projectId }).then((r) => setCommands(r.commands), () => {});
  }, [projectId]);
  useEffect(() => {
    reload();
  }, [reload]);
  return { commands, reload };
}

/** Up to 3 pinned chat command chips above the composer + compact manager dialog (#268c). */
export function ChatCommandsBar({
  projectId,
  commands,
  reload,
  onFill,
  onSendDirect,
}: {
  projectId: string;
  commands: ChatCommand[];
  reload: () => void;
  onFill: (prompt: string) => void;
  onSendDirect: (prompt: string) => void;
}) {
  const { t } = useTranslation("session");
  const st = useStore();
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [prompt, setPrompt] = useState("");
  const [sendDirectly, setSendDirectly] = useState(false);
  const [pinned, setPinned] = useState(true);
  const [busy, setBusy] = useState(false);

  const pinnedList = useMemo(
    () => commands.filter((c) => c.pinned).sort((a, b) => a.pinOrder - b.pinOrder).slice(0, 3),
    [commands],
  );

  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim() || !prompt.trim() || busy) return;
    setBusy(true);
    try {
      await local.saveChatCommand({
        command: {
          commandId: "",
          name: name.trim(),
          description: description.trim(),
          prompt: prompt.trim(),
          sendDirectly,
          pinned,
          pinOrder: pinnedList.length + 1,
          projectId,
        },
      });
      setName("");
      setDescription("");
      setPrompt("");
      reload();
    } catch (e2) {
      st.show(errorText(e2));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (commandId: string) => {
    try {
      await local.deleteChatCommand({ commandId });
      reload();
    } catch (e2) {
      st.show(errorText(e2));
    }
  };

  const togglePin = async (cmd: ChatCommand) => {
    try {
      await local.saveChatCommand({
        command: { ...cmd, pinned: !cmd.pinned },
      });
      reload();
    } catch (e2) {
      st.show(errorText(e2));
    }
  };

  return (
    <div className="chat-cmds-bar">
      {pinnedList.map((cmd) => (
        <button
          key={cmd.commandId}
          type="button"
          className="chip sm"
          title={cmd.description || cmd.prompt}
          onClick={() => (cmd.sendDirectly ? onSendDirect(cmd.prompt) : onFill(cmd.prompt))}
        >
          <Icon name={cmd.sendDirectly ? "bolt" : "sparkle"} className="sm" />
          /{cmd.name}
        </button>
      ))}
      <button type="button" className="chip sm ghost" onClick={() => setOpen(true)} title={t("extras.commandsManage")}>
        <Icon name="plus" className="sm" />
        {t("extras.commandsBtn")}
      </button>
      {open && (
        <div className="ws-modal-backdrop" role="dialog" aria-modal="true" aria-label={t("extras.commandsManage")}>
          <div className="ws-modal">
            <div className="ws-modal-head">
              <h3>{t("extras.commandsManage")}</h3>
              <button type="button" className="tb" onClick={() => setOpen(false)} aria-label={t("extras.close")}><Icon name="x" /></button>
            </div>
            <div className="ws-modal-body">
              <form className="ws-cmd-form" onSubmit={save}>
                <div className="ws-grid2">
                  <input className="field" value={name} onChange={(e) => setName(e.target.value)} placeholder={t("extras.commandName")} required />
                  <input className="field" value={description} onChange={(e) => setDescription(e.target.value)} placeholder={t("extras.commandDesc")} />
                </div>
                <textarea className="field" rows={2} value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder={t("extras.commandPrompt")} required />
                <div className="ws-row-actions">
                  <label className="ws-check">
                    <input type="checkbox" checked={sendDirectly} onChange={(e) => setSendDirectly(e.target.checked)} />
                    <span>{t("extras.commandSendDirectly")}</span>
                  </label>
                  <label className="ws-check">
                    <input type="checkbox" checked={pinned} onChange={(e) => setPinned(e.target.checked)} />
                    <span>{t("extras.commandPin")}</span>
                  </label>
                  <button type="submit" className="btn sm primary" disabled={busy}>{t("extras.add")}</button>
                </div>
              </form>
              <div className="ws-cmd-list">
                {commands.length === 0 && <div className="ws-empty">{t("extras.commandsEmpty")}</div>}
                {commands.map((cmd) => (
                  <div key={cmd.commandId} className="ws-cmd-row">
                    <div className="ws-todo-body">
                      <b>/{cmd.name}</b> {cmd.description && <span className="dim">· {cmd.description}</span>}
                      <div className="ws-todo-note">{cmd.prompt}</div>
                    </div>
                    <button type="button" className="btn sm" onClick={() => void togglePin(cmd)}>
                      {cmd.pinned ? t("extras.commandUnpin") : t("extras.commandPin")}
                    </button>
                    <button type="button" className="tb" onClick={() => void remove(cmd.commandId)} aria-label={t("extras.delete")}>
                      <Icon name="trash" className="sm" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

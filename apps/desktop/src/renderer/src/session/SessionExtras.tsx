import { useCallback, useEffect, useMemo, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { codingAgentTitle, dateOf, displayTitle, durationText } from "@aide/core";
import type { Persona } from "@aide/proto/identity";
import type { ChatCommand } from "@aide/proto/local";
import { AutomationSchedule_Kind, type UsageWindow } from "@aide/proto/machine";
import { SessionStatus, type AgentTodo, type Session, type SessionEvent } from "@aide/proto/session";
import { i18n } from "../../../shared/i18n";
import { local } from "../api";
import { Icon } from "../icons";
import { Check, ClockField, Picker, Segmented, Stepper, clockValid } from "../Picker";
import { SRow, Switch } from "../settings/common";
import { ErrorLine, useAction } from "../sheets/common";
import { machineName } from "../names";
import { shortUsageGroup } from "../composerTelemetry";
import { usageWindow } from "../plainWords";
import { errorText, useNow, useStore, type Sheet, type Store } from "../store";
import { quoteInComposer } from "./prefill";
import { quotaRings, quotaTone, remainingPct } from "./quotaRings";

/** Restarts the underlying coding-agent process in place without clearing session history or unsent draft (#258). */
export async function restartSessionEngine(st: Store, s: Session): Promise<boolean> {
  try {
    const res = await local.restartSession({ sessionId: s.sessionId });
    const prev = res.previousPid ? String(res.previousPid) : "-";
    const next = res.newPid ? String(res.newPid) : "-";
    st.show(i18n.t("session:extras.restarted", { prev, next }));
    return true;
  } catch (e) {
    st.fail(e);
    return false;
  }
}

/** One window in words for the badge's tooltip: "5 小时：剩余 80% · 每小时 0.7% · 约 2 天后耗尽". */
function quotaLine(w: UsageWindow, t: TFunction<"session">, now: Date): string {
  const u = usageWindow(w.key);
  const name = [shortUsageGroup(w.label), i18n.t(`common:usageWindow.${u.key}`, { count: u.count, model: u.model })].filter(Boolean).join(" ");
  const parts = [t("extras.quotaLine", { window: name, pct: remainingPct(w.utilization) })];
  if (w.burnRatePerHour > 0) parts.push(t("extras.quotaBurn", { burn: w.burnRatePerHour.toFixed(1) }));
  const at = dateOf(w.estimatedExhaustionAt);
  if (at) parts.push(t("extras.quotaEta", { eta: durationText(Math.max(0, at.getTime() - now.getTime())) }));
  return parts.join(" · ");
}

/** One ring of the badge: its track, and what is left as an arc from the top, clockwise. */
function QuotaRing({ w, r, which }: { w: UsageWindow; r: number; which: "outer" | "inner" }) {
  const arc = remainingPct(w.utilization);
  return (
    <g className={`qb-ring qb-${which} qb-${quotaTone(w)}`} data-pct={arc}>
      <circle className="qb-track" cx="8" cy="8" r={r} />
      {arc > 0 && <circle className="qb-arc" cx="8" cy="8" r={r} pathLength={100} strokeDasharray={`${arc} 100`} transform="rotate(-90 8 8)" />}
    </g>
  );
}

/**
 * The session bar's plan usage (#265), as two rings (所有者 2026-12-19，附参考图「两个圈，内圈代表周限额，外圈代表五小时限额」):
 * outer the five hours, inner the week, each arc and number what is left (所有者裁定「改成剩余吧」, #304), green while
 * fine and orange when it runs out before it resets, red when used up, the two numbers beside them in the same colours; the rate and when it runs out in its tooltip. A click
 * opens the quota settings.
 */
export function QuotaBadge({ s }: { s: Session }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const machine = st.machines.find((m) => m.machineId === s.machineId);
  const agent = machine?.status?.agents.find((a) => a.name === s.agent);
  const windows = agent?.usage?.windows;
  const { outer, inner } = useMemo(() => quotaRings(windows ?? []), [windows]);
  const now = useNow(30_000);
  if (!outer && !inner) return null;
  const tip = [outer, inner].filter((w): w is UsageWindow => !!w).map((w) => quotaLine(w, t, now));
  tip.push(t("extras.quotaOpen"));
  const num = (w: UsageWindow, which: "outer" | "inner") => (
    <span className={`qb-n qb-${which} qb-${quotaTone(w)}`}>{remainingPct(w.utilization)}%</span>
  );
  return (
    <button
      type="button"
      className="quota-badge"
      data-testid="session-quota-badge"
      title={tip.join("\n")}
      aria-label={tip.join("; ")}
      onClick={() => window.aide?.openSettings("general")}
    >
      <svg className="qb-rings" viewBox="0 0 16 16" aria-hidden="true">
        {outer && <QuotaRing w={outer} r={7} which="outer" />}
        {inner && <QuotaRing w={inner} r={3.5} which="inner" />}
      </svg>
      <span className="qb-nums">
        {outer && num(outer, "outer")}
        {outer && inner && <span className="qb-sep">/</span>}
        {inner && num(inner, "inner")}
      </span>
    </button>
  );
}

/** The latest message of a session's conversation, its own or its agent's: what Forward sends on (#263). */
export function latestMessage(events: SessionEvent[]): { seq: bigint; text: string } {
  for (let i = events.length - 1; i >= 0; i--) {
    const ev = events[i];
    if ((ev.kind.case === "agentMessage" || ev.kind.case === "userMessage") && ev.kind.value.text.trim()) {
      return { seq: ev.seq, text: ev.kind.value.text };
    }
  }
  return { seq: 0n, text: "" };
}

/** Cross-machine session message + attachment forwarding, a sheet (#263, #270). */
export function ForwardSheet({ sheet }: { sheet: Extract<Sheet, { kind: "forward" }> }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const { s } = sheet;
  // Not to an archived session; found by its title, machine or agent (工单 #291 #69).
  const targets = useMemo(
    () => st.sessions.filter((x) => x.sessionId !== s.sessionId && x.status !== SessionStatus.ARCHIVED),
    [st.sessions, s.sessionId],
  );
  const [query, setQuery] = useState("");
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return targets;
    return targets.filter((x) => [displayTitle(x), machineName(st, x.machineId), codingAgentTitle(x.agent)].some((w) => w.toLowerCase().includes(q)));
  }, [targets, query, st]);
  const [picked, setTargetId] = useState(targets[0]?.sessionId ?? "");
  const targetId = shown.some((x) => x.sessionId === picked) ? picked : (shown[0]?.sessionId ?? "");
  const [text, setText] = useState(sheet.text);
  const [note, setNote] = useState("");
  const [expectReply, setExpectReply] = useState(true);
  const [includeAttachments, setIncludeAttachments] = useState(true);
  const act = useAction();

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!targetId || act.busy) return;
    await act.go(async () => {
      const res = await local.forwardSessionMessage({
        sourceSessionId: s.sessionId,
        sourceEventSeq: sheet.seq,
        text: text.trim() === sheet.text.trim() ? "" : text.trim(),
        targetSessionId: targetId,
        expectReply,
        includeAttachments,
        note: note.trim(),
      });
      st.show(t("extras.forwarded", { count: res.attachmentCount }));
      st.set({ sheet: null });
    });
  };

  return (
    <form onSubmit={submit}>
      <h3 id="sheet-title">{t("extras.forwardTitle")}</h3>
      <p className="sub">{t("extras.forwardSub")}</p>
      <div className="fgroup">
        <div className="frow">
          <span className="fl">{t("extras.forwardTarget")}</span>
          <span className="fv">
            {targets.length > 6 && (
              <input
                className="field"
                type="search"
                aria-label={t("extras.forwardSearch")}
                placeholder={t("extras.forwardSearch")}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                style={{ width: 160 }}
              />
            )}
            {shown.length ? (
              <Picker
                className="extras-pick wide"
                label={t("extras.forwardTarget")}
                value={targetId}
                onChange={setTargetId}
                options={shown.map((x) => ({
                  value: x.sessionId,
                  label: `${machineName(st, x.machineId)} · ${displayTitle(x)} (${codingAgentTitle(x.agent)})`,
                }))}
              />
            ) : (
              t(targets.length ? "extras.forwardNoMatch" : "extras.forwardNoTargets")
            )}
          </span>
        </div>
        <SRow title={t("extras.forwardExpectReply")}>
          <Switch on={expectReply} label={t("extras.forwardExpectReply")} set={setExpectReply} />
        </SRow>
        <SRow title={t("extras.forwardIncludeAttachments")}>
          <Switch on={includeAttachments} label={t("extras.forwardIncludeAttachments")} set={setIncludeAttachments} />
        </SRow>
      </div>
      <label className="wk-lab" htmlFor="fwd-text">{t("extras.forwardText")}</label>
      <textarea id="fwd-text" className="field" rows={5} value={text} onChange={(e) => setText(e.target.value)} />
      <label className="wk-lab" htmlFor="fwd-note">{t("extras.forwardNote")}</label>
      <input id="fwd-note" className="field" value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("extras.forwardNotePlaceholder")} />
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("extras.cancel")}</button>
        <button type="submit" className="btn primary" disabled={!targetId || act.busy}>
          {act.busy ? t("extras.sending") : t("extras.forwardSubmit")}
        </button>
      </div>
    </form>
  );
}

/** Cross-engine (and optional cross-machine) handoff, a sheet (#266 + #250 + #267, #270). */
export function HandoffSheet({ s }: { s: Session }) {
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
  const act = useAction();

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
    if (!targetAgent || act.busy) return;
    await act.go(async () => {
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
      st.set({ sheet: null });
      if (res.targetSession) st.select(res.targetSession.sessionId, res.targetSession);
    });
  };

  return (
    <form onSubmit={submit}>
      <h3 id="sheet-title">{t("extras.handoffTitle")}</h3>
      <p className="sub">{t("extras.handoffHint")}</p>
      <div className="fgroup">
        <div className="frow">
          <span className="fl">{t("extras.handoffMachine")}</span>
          <span className="fv">
            <Picker
              className="extras-pick"
              label={t("extras.handoffMachine")}
              value={targetMachineId}
              onChange={setTargetMachineId}
              options={onlineMachines.map((m) => ({ value: m.machineId, label: m.machineName }))}
            />
          </span>
        </div>
        <div className="frow">
          <span className="fl">{t("extras.handoffEngine")}</span>
          <span className="fv">
            <Picker
              className="extras-pick"
              label={t("extras.handoffEngine")}
              value={targetAgent}
              onChange={setTargetAgent}
              disabled={availableAgents.length === 0}
              options={availableAgents.map((a) => ({ value: a.name, label: codingAgentTitle(a.name) }))}
            />
          </span>
        </div>
        {savedAgents.length > 0 && (
          <div className="frow">
            <span className="fl">{t("extras.handoffSavedAgent")}</span>
            <span className="fv">
              <Picker
                className="extras-pick"
                label={t("extras.handoffSavedAgent")}
                value={savedAgentId}
                onChange={(id) => {
                  setSavedAgentId(id);
                  const p = savedAgents.find((x) => x.personaId === id);
                  if (p) {
                    if (p.machineId) setTargetMachineId(p.machineId);
                    if (p.agent) setTargetAgent(p.agent);
                  }
                }}
                options={[
                  { value: "", label: t("extras.handoffNoSavedAgent") },
                  ...savedAgents.map((p) => ({ value: p.personaId, label: `${p.name} (${codingAgentTitle(p.agent)})` })),
                ]}
              />
            </span>
          </div>
        )}
      </div>
      <label className="wk-lab" htmlFor="hof-goal">{t("extras.handoffGoal")}</label>
      <input id="hof-goal" className="field" value={goal} onChange={(e) => setGoal(e.target.value)} />
      <div className="sheet-2col">
        <div>
          <label className="wk-lab" htmlFor="hof-done">{t("extras.handoffCompleted")}</label>
          <textarea id="hof-done" className="field" rows={3} value={completed} onChange={(e) => setCompleted(e.target.value)} placeholder={t("extras.onePerLine")} />
        </div>
        <div>
          <label className="wk-lab" htmlFor="hof-left">{t("extras.handoffRemaining")}</label>
          <textarea id="hof-left" className="field" rows={3} value={remaining} onChange={(e) => setRemaining(e.target.value)} placeholder={t("extras.onePerLine")} />
        </div>
      </div>
      <label className="wk-lab" htmlFor="hof-files">{t("extras.handoffKeyFiles")}</label>
      <input id="hof-files" className="field mono" value={keyFiles} onChange={(e) => setKeyFiles(e.target.value)} placeholder="src/app.ts" />
      <label className="wk-lab" htmlFor="hof-note">{t("extras.handoffNote")}</label>
      <textarea id="hof-note" className="field" rows={2} value={userNote} onChange={(e) => setUserNote(e.target.value)} />
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("extras.cancel")}</button>
        <button type="submit" className="btn primary" disabled={!targetAgent || act.busy}>
          {act.busy ? t("extras.handoffRunning") : t("extras.handoffSubmit")}
        </button>
      </div>
    </form>
  );
}

/** Session-scoped Agent Todos, in the page's right column where its sessions list otherwise is (#268a, #270). */
export function SessionTodos({ s, onClose }: { s: Session; onClose: () => void }) {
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
      st.fail(e2);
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
      st.fail(e2);
    }
  };

  const remove = async (todoId: string) => {
    try {
      await local.deleteAgentTodo({ machineId: s.machineId, todoId });
      load();
    } catch (e2) {
      st.fail(e2);
    }
  };

  const row = (item: AgentTodo) => (
    <div key={item.todoId} className={`todo-row ${item.done ? "done" : ""}`}>
      <Check on={item.done} label={item.title} set={() => void toggle(item)} />
      <div className="tx">
        <span className="t">{item.title}</span>
        {item.note && <span className="nt">{item.note}</span>}
        <span className="mt">{item.createdBy === "agent" ? t("extras.todoByAgent") : t("extras.todoByOwner")}</span>
      </div>
      <button type="button" className="tb del" onClick={() => void remove(item.todoId)} title={t("extras.delete")} aria-label={t("extras.delete")}>
        <Icon name="trash" className="sm" />
      </button>
    </div>
  );
  const open = todos.filter((x) => !x.done);
  const done = todos.filter((x) => x.done);

  return (
    <aside className="insp-col todo-col" aria-label={t("extras.todosTitle")}>
      <div className="todo-top">
        <b>{t("extras.todosTitle")}</b>
        <span className="n">{todos.length}</span>
        <span className="gap" />
        <button type="button" className="tb" onClick={load} disabled={loading} title={t("extras.refresh")} aria-label={t("extras.refresh")}>
          <Icon name="retry" className="sm" />
        </button>
        <button type="button" className="tb" onClick={onClose} title={t("extras.close")} aria-label={t("extras.close")}>
          <Icon name="x" className="sm" />
        </button>
      </div>
      <form className="todo-add" onSubmit={add}>
        <input className="field" value={title} onChange={(e) => setTitle(e.target.value)} placeholder={t("extras.todoAddPlaceholder")} aria-label={t("extras.todoAddPlaceholder")} />
        <input className="field sm" value={note} onChange={(e) => setNote(e.target.value)} placeholder={t("extras.todoNotePlaceholder")} aria-label={t("extras.todoNotePlaceholder")} />
        <div className="r">
          <button type="submit" className="btn sm primary" disabled={!title.trim()}>{t("extras.add")}</button>
        </div>
      </form>
      {err && <p className="todo-err" role="alert">{err}</p>}
      {open.length > 0 && (
        <div role="group" aria-label={t("extras.todosOpen")}>
          <div className="todo-h">{t("extras.todosOpen")}</div>
          {open.map(row)}
        </div>
      )}
      {done.length > 0 && (
        <div role="group" aria-label={t("extras.todosDone")}>
          <div className="todo-h">{t("extras.todosDone")}</div>
          {done.map(row)}
        </div>
      )}
      {todos.length === 0 && !loading && <div className="todo-empty">{t("extras.todosEmpty")}</div>}
    </aside>
  );
}

const scheduleKinds = [
  [AutomationSchedule_Kind.ONCE, "scheduleOnce"],
  [AutomationSchedule_Kind.DAILY, "scheduleDaily"],
  [AutomationSchedule_Kind.WEEKDAYS, "scheduleWeekdays"],
  [AutomationSchedule_Kind.HOURLY, "scheduleHourly"],
] as const;

/** One-shot or recurring scheduled dispatch to the current session, a sheet (#265, #270). */
export function ScheduleSheet({ s }: { s: Session }) {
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
  const [time, setTime] = useState("09:00");
  const [minute, setMinute] = useState("0");
  const [deferWhenOffline, setDeferWhenOffline] = useState(true);
  const act = useAction();

  const [hh, mm] = time.split(":").map((x) => Number.parseInt(x, 10));
  const min = Number.parseInt(minute, 10);
  const timeOK =
    kind === AutomationSchedule_Kind.ONCE
      ? clockValid("datetime", runAt)
      : kind === AutomationSchedule_Kind.HOURLY
        ? min >= 0 && min <= 59
        : clockValid("time", time) && hh >= 0 && hh <= 23 && mm >= 0 && mm <= 59;
  const ready = prompt.trim() !== "" && timeOK;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || act.busy) return;
    const schedule =
      kind === AutomationSchedule_Kind.ONCE
        ? { kind, minute: 0, hour: 0, weekday: 0, runAt: timestampFromDate(new Date(runAt)) }
        : kind === AutomationSchedule_Kind.HOURLY
          ? { kind, minute: min, hour: 0, weekday: 1 }
          : { kind, minute: mm, hour: hh, weekday: 1 };
    await act.go(async () => {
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
      st.set({ sheet: null });
    });
  };

  return (
    <form onSubmit={submit}>
      <h3 id="sheet-title">{t("extras.scheduleTitle")}</h3>
      <p className="sub">{t("extras.scheduleSub")}</p>
      <div className="fgroup">
        <div className="frow">
          <label className="fl" htmlFor="sch-name">{t("extras.scheduleName")}</label>
          <span className="fv">
            <input id="sch-name" className="field" style={{ width: "min(260px, 100%)" }} value={name} onChange={(e) => setName(e.target.value)} placeholder={t("extras.scheduleNamePlaceholder")} />
          </span>
        </div>
        <div className="frow">
          <span className="fl">{t("extras.scheduleKind")}</span>
          <span className="fv">
            <Segmented label={t("extras.scheduleKind")} value={kind} onChange={setKind} options={scheduleKinds.map(([k, key]) => ({ value: k, label: t(`extras.${key}`) }))} />
          </span>
        </div>
        <div className="frow">
          <label className="fl" htmlFor="sch-time">
            {kind === AutomationSchedule_Kind.ONCE ? t("extras.scheduleRunAt") : kind === AutomationSchedule_Kind.HOURLY ? t("extras.scheduleMinute") : t("extras.scheduleTime")}
          </label>
          <span className="fv">
            {kind === AutomationSchedule_Kind.ONCE ? (
              <ClockField id="sch-time" kind="datetime" width={200} value={runAt} onChange={setRunAt} />
            ) : kind === AutomationSchedule_Kind.HOURLY ? (
              <Stepper id="sch-time" min={0} max={59} value={minute} onChange={setMinute} />
            ) : (
              <ClockField id="sch-time" kind="time" width={96} value={time} onChange={setTime} />
            )}
          </span>
        </div>
        <SRow title={t("extras.scheduleDeferOffline")}>
          <Switch on={deferWhenOffline} label={t("extras.scheduleDeferOffline")} set={setDeferWhenOffline} />
        </SRow>
      </div>
      <label className="wk-lab" htmlFor="sch-prompt">{t("extras.schedulePrompt")}</label>
      <textarea id="sch-prompt" className="field" rows={4} value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder={t("extras.schedulePromptPlaceholder")} required />
      <ErrorLine text={act.error} />
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("extras.cancel")}</button>
        <button type="submit" className="btn primary" disabled={!ready || act.busy}>
          {act.busy ? t("extras.sending") : t("extras.scheduleSubmit")}
        </button>
      </div>
    </form>
  );
}

/** The selection's text when it lies in one of the agent's replies (or spills over its end, as a triple click's does), to quote it. */
function repliedText(range: Range): string | undefined {
  const at = range.startContainer;
  const reply = (at instanceof Element ? at : at.parentElement)?.closest(".am .md");
  if (!reply) return undefined;
  const within = range.cloneRange();
  if (!reply.contains(range.endContainer)) within.setEndAfter(reply.lastChild!);
  return within.toString().trim() === range.toString().trim() ? window.getSelection()!.toString().trim() : undefined;
}

/**
 * Out-of-band Mini Assistant popover on text selection inside session chat (#268b). Zero main-session mutation. Where
 * the session takes the owner's messages, what is selected in a reply can be quoted in the message box too.
 */
export function MiniAssistantPopover({ s, containerRef }: { s: Session; containerRef: React.RefObject<HTMLDivElement | null> }) {
  const { t, i18n } = useTranslation("session");
  const [selection, setSelection] = useState<{ text: string; quote?: string; top: number; left: number } | null>(null);
  const writable = s.createdBy === "owner" && s.status !== SessionStatus.ARCHIVED;
  const [busy, setBusy] = useState(false);
  const [panel, setPanel] = useState<{ action: "explain" | "translate"; selected: string; result: string; meta: string; err: string } | null>(null);

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    // Placed where the selection is now: on mouse-up, and again as the conversation scrolls under it; scrolled out
    // of sight, it goes (工单 #291 #69).
    let frame = 0;
    const check = () => {
      const sel = window.getSelection();
      const text = sel?.toString().trim() ?? "";
      const quote = writable && sel && sel.rangeCount > 0 && text !== "" ? repliedText(sel.getRangeAt(0)) : undefined;
      if ((text.length < 3 && !quote) || !sel || sel.rangeCount === 0) {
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
      if (rect.bottom < box.top || rect.top > box.bottom) {
        setSelection(null);
        return;
      }
      setSelection({
        text: text.slice(0, 1200),
        quote,
        top: Math.max(8, rect.top - box.top - 36),
        left: Math.max(8, Math.min(box.width - (quote ? 260 : 180), rect.left - box.left)),
      });
    };
    const onScroll = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(check);
    };
    el.addEventListener("mouseup", check);
    el.addEventListener("scroll", onScroll, true);
    return () => {
      cancelAnimationFrame(frame);
      el.removeEventListener("mouseup", check);
      el.removeEventListener("scroll", onScroll, true);
    };
  }, [containerRef, writable]);

  const quoteIt = (text: string) => {
    window.getSelection()?.removeAllRanges();
    setSelection(null);
    quoteInComposer(s.sessionId, text);
    // Once the box shows it: to go on writing under it.
    requestAnimationFrame(() => {
      const box = containerRef.current?.querySelector<HTMLTextAreaElement>(".mbox textarea.composer-in");
      box?.focus();
      box?.setSelectionRange(box.value.length, box.value.length);
      if (box) box.scrollTop = box.scrollHeight;
    });
  };

  // Esc closes it: the bar first, then the answer (工单 #291 #69).
  const open = selection !== null || panel !== null;
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      e.stopPropagation();
      // The bar goes with the selection, so scrolling doesn't bring it back.
      if (selection) (window.getSelection()?.removeAllRanges(), setSelection(null));
      else setPanel(null);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [open, selection]);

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
          {selection.quote && (
            <button type="button" className="btn sm" title={t("extras.quoteTitle")} onMouseDown={(e) => e.preventDefault()} onClick={() => quoteIt(selection.quote!)}>
              <Icon name="reply" className="sm" />
              {t("extras.quote")}
            </button>
          )}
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
          <div className="mini-assist-head">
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
            {busy ? <span className="dim">{t("extras.miniLoading")}</span> : panel.err ? <span className="mini-assist-err">{panel.err}</span> : panel.result}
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

/** Up to 3 pinned chat command chips above the composer, and the way to the commands' sheet (#268c, #270). */
export function ChatCommandsBar({
  commands,
  onFill,
  onSendDirect,
}: {
  commands: ChatCommand[];
  onFill: (prompt: string) => void;
  onSendDirect: (prompt: string) => void;
}) {
  const pinnedList = useMemo(() => pinnedCommands(commands), [commands]);
  if (pinnedList.length === 0) return null;
  return (
    <div className="chat-cmds-bar">
      {pinnedList.map((cmd) => (
        <button
          key={cmd.commandId}
          type="button"
          className="chip"
          title={cmd.description || cmd.prompt}
          onClick={() => (cmd.sendDirectly ? onSendDirect(cmd.prompt) : onFill(cmd.prompt))}
        >
          <Icon name={cmd.sendDirectly ? "bolt" : "sparkle"} className="sm" />
          /{cmd.name}
        </button>
      ))}
    </div>
  );
}

/** The pinned commands, as the composer shows them: up to 3, in their order. */
function pinnedCommands(commands: ChatCommand[]): ChatCommand[] {
  return commands.filter((c) => c.pinned).sort((a, b) => a.pinOrder - b.pinOrder).slice(0, 3);
}

/** The owner's chat commands, a sheet (#268c, #270): a new one on top, those there are under it. */
export function ChatCommandsSheet({ projectId, reload }: { projectId: string; reload: () => void }) {
  const { t } = useTranslation("session");
  const st = useStore();
  const own = useChatCommands(projectId);
  const commands = own.commands;
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [prompt, setPrompt] = useState("");
  const [sendDirectly, setSendDirectly] = useState(false);
  const [pinned, setPinned] = useState(true);
  const [busy, setBusy] = useState(false);
  // The sheet's own list, and the composer's chips under it.
  const changed = () => {
    own.reload();
    reload();
  };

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
          pinOrder: pinnedCommands(commands).length + 1,
          projectId,
        },
      });
      setName("");
      setDescription("");
      setPrompt("");
      changed();
    } catch (e2) {
      st.fail(e2);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (commandId: string) => {
    try {
      await local.deleteChatCommand({ commandId });
      changed();
    } catch (e2) {
      st.fail(e2);
    }
  };

  const togglePin = async (cmd: ChatCommand) => {
    try {
      await local.saveChatCommand({
        command: { ...cmd, pinned: !cmd.pinned },
      });
      changed();
    } catch (e2) {
      st.fail(e2);
    }
  };

  return (
    <>
      <form onSubmit={save}>
        <h3 id="sheet-title">{t("extras.commandsManage")}</h3>
        <div className="sheet-2col">
          <div>
            <label className="wk-lab" htmlFor="cmd-name">{t("extras.commandNameLabel")}</label>
            <input id="cmd-name" className="field" value={name} onChange={(e) => setName(e.target.value)} placeholder={t("extras.commandName")} required />
          </div>
          <div>
            <label className="wk-lab" htmlFor="cmd-desc">{t("extras.commandDesc")}</label>
            <input id="cmd-desc" className="field" value={description} onChange={(e) => setDescription(e.target.value)} placeholder={t("extras.commandDesc")} />
          </div>
        </div>
        <label className="wk-lab" htmlFor="cmd-prompt">{t("extras.commandPromptLabel")}</label>
        <textarea id="cmd-prompt" className="field" rows={3} value={prompt} onChange={(e) => setPrompt(e.target.value)} placeholder={t("extras.commandPrompt")} required />
        <div className="fgroup cmd-opts">
          <SRow title={t("extras.commandSendDirectly")}>
            <Switch on={sendDirectly} label={t("extras.commandSendDirectly")} set={setSendDirectly} />
          </SRow>
          <SRow title={t("extras.commandPin")}>
            <Switch on={pinned} label={t("extras.commandPin")} set={setPinned} />
          </SRow>
        </div>
        <div className="sheet-foot cmd-add">
          <button type="submit" className="btn primary" disabled={busy}>{t("extras.add")}</button>
        </div>
      </form>
      <div className="fhead cmd-head">{t("extras.commandsExisting")}</div>
      {commands.length === 0 ? (
        <p className="sheet-note muted cmd-empty">{t("extras.commandsEmpty")}</p>
      ) : (
        <div className="fgroup" role="list" aria-label={t("extras.commandsExisting")}>
          {commands.map((cmd) => (
            <div key={cmd.commandId} className="frow" role="listitem" aria-label={`/${cmd.name}`}>
              <div className="ft">
                <div>
                  <b>/{cmd.name}</b> {cmd.description && <span className="dim">· {cmd.description}</span>}
                </div>
                <div className="fdesc">{cmd.prompt}</div>
              </div>
              <button type="button" className="btn sm" onClick={() => void togglePin(cmd)}>
                {cmd.pinned ? t("extras.commandUnpin") : t("extras.commandPin")}
              </button>
              <button type="button" className="tb" onClick={() => void remove(cmd.commandId)} title={t("extras.delete")} aria-label={t("extras.delete")}>
                <Icon name="trash" className="sm" />
              </button>
            </div>
          ))}
        </div>
      )}
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("extras.done")}</button>
      </div>
    </>
  );
}

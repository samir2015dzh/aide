import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { agoText, allBots, dateOf, displayTitle, projectTitle, type Bot } from "@aide/core";
import { RoomMode, type RoomMemberCheck } from "@aide/proto/machine";
import { projectsFor } from "../AgentList";
import { local } from "../api";
import { BotFace } from "../bots/BotFace";
import { useRoster } from "../bots/roster";
import { WhyOff } from "../components";
import { forgetNotes } from "../diffNotes";
import { Check, Picker, Segmented } from "../Picker";
import { reachProblem, unreachableKey } from "../roomReach";
import { forgetDraft } from "../session/drafts";
import { errorText, useNow, useStore } from "../store";
import { useCloseSheet, useSheetDirty } from "./close";

/**
 * Deleting a room (工单 #73): what becomes of its members' sessions is said and chosen, never done quietly — the room
 * alone (the sessions stay in their projects), or the sessions made for this room too, listed.
 */
export function DeleteRoomSheet({ machineId, roomId, name, members }: { machineId: string; roomId: string; name: string; members: { name: string; sessionId: string }[] }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [withSessions, setWithSessions] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const sessions = members.map((m) => ({ ...m, s: st.sessions.find((x) => x.sessionId === m.sessionId) }));
  const go = async () => {
    setBusy(true);
    setError("");
    try {
      await local.deleteRoom({ machineId, roomId });
      const failed: string[] = [];
      if (withSessions) {
        for (const m of sessions) await local.deleteSession({ sessionId: m.sessionId }).then(() => (forgetNotes(m.sessionId), forgetDraft(`session:${m.sessionId}`)), () => failed.push(m.name));
      }
      st.set({ sheet: null, selection: { kind: "overview" } });
      st.show(failed.length ? t("rooms.deletedSomeKept", { name, names: failed.join("、") }) : t(withSessions ? "rooms.deletedWith" : "rooms.deleted", { name, count: sessions.length }));
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };
  return (
    <>
      <h3 id="sheet-title">{t("rooms.deleteTitle", { name })}</h3>
      <p className="sub">{t("rooms.deleteSub")}</p>
      <div className="fgroup" role="radiogroup" aria-label={t("rooms.deleteChoice")}>
        <button type="button" className="frow choice" role="radio" aria-checked={!withSessions} onClick={() => setWithSessions(false)}>
          <Check on={!withSessions} label={t("rooms.deleteRoomOnly")} set={() => setWithSessions(false)} />
          <span className="ft">
            <span>{t("rooms.deleteRoomOnly")}</span>
            <span className="fdesc">{t("rooms.deleteRoomOnlyDesc", { count: sessions.length })}</span>
          </span>
        </button>
        <button type="button" className="frow choice" role="radio" aria-checked={withSessions} disabled={sessions.length === 0} onClick={() => setWithSessions(true)}>
          <Check on={withSessions} label={t("rooms.deleteWithSessions")} set={() => setWithSessions(true)} disabled={sessions.length === 0} />
          <span className="ft">
            <span>{t("rooms.deleteWithSessions")}</span>
            <span className="fdesc">{t("rooms.deleteWithSessionsDesc", { count: sessions.length })}</span>
          </span>
        </button>
      </div>
      {sessions.length > 0 && (
        <>
          <div className="fhead">{t("rooms.deleteAffected", { count: sessions.length })}</div>
          <div className="fgroup" role="list">
            {sessions.map((m) => (
              <div key={m.sessionId} className="frow" role="listitem">
                <span className="ft">
                  <span>{m.name}</span>
                  <span className="fdesc">{m.s ? `${displayTitle(m.s)} · ${m.s.projectId}` : t("rooms.sessionElsewhere")}</span>
                </span>
              </div>
            ))}
          </div>
        </>
      )}
      {error && <p className="err" role="alert">{error}</p>}
      <div className="sheet-foot">
        <button type="button" className="btn" onClick={() => st.set({ sheet: null })}>{t("rooms.cancel")}</button>
        <button type="button" className="btn primary destructive" disabled={busy} onClick={() => void go()}>{busy ? t("rooms.deleting") : t(withSessions ? "rooms.deleteWithButton" : "rooms.deleteButton")}</button>
      </div>
    </>
  );
}

/** Making a room: its name, the bots in it (a coding agent with the project it works in), how it is run. */
export function NewRoomSheet() {
  const st = useStore();
  const { t } = useTranslation("common");
  const bots = allBots(useRoster()).filter((b) => b.kind === "personal" || (b.agent && b.key.startsWith("m:")));
  const [name, setName] = useState("");
  const pickId = useId();
  const [picked, setPicked] = useState<Record<string, string>>({}); // bot key → project ("" for a personal agent)
  // Cancelled with a name or members picked, it asks first (工单 #291 #3).
  useSheetDirty(name.trim() !== "" || Object.keys(picked).length > 0);
  const close = useCloseSheet();
  const [mode, setMode] = useState(RoomMode.MANUAL);
  const [maxRounds, setMaxRounds] = useState(6);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // Each member picked is asked of for real (工单 #159), not taken from the roster: bot key → its check (undefined
  // while asked, null when it couldn't be). warned: the members the owner was told may not take their turn.
  const [checks, setChecks] = useState<Record<string, RoomMemberCheck | null | undefined>>({});
  const [warned, setWarned] = useState("");
  const now = useNow(30_000);
  const projectsOf = (b: Bot) => projectsFor(st.projects.filter((p) => p.machineId === b.machineId), b.agent);
  const member = (k: string, project = picked[k] ?? "") => ({ botKey: k, projectId: project, name: bots.find((b) => b.key === k)?.name ?? "" });
  const check = async (ms: ReturnType<typeof member>[]) => {
    setChecks((c) => ({ ...c, ...Object.fromEntries(ms.map((m) => [m.botKey, undefined])) }));
    try {
      const res = await local.checkRoomMembers({ members: ms });
      setChecks((c) => ({ ...c, ...Object.fromEntries(res.members.map((m) => [m.botKey, m])) }));
      return res.members;
    } catch (err) {
      setChecks((c) => ({ ...c, ...Object.fromEntries(ms.map((m) => [m.botKey, null])) }));
      throw err;
    }
  };
  const toggle = (b: Bot) => {
    const next = { ...picked };
    if (b.key in next) delete next[b.key];
    else {
      next[b.key] = b.kind === "personal" ? "" : (projectsOf(b)[0]?.projectId ?? "");
      check([member(b.key, next[b.key])]).catch((err) => setError(errorText(err)));
    }
    setPicked(next);
    setWarned("");
  };
  const reachWords = (c: RoomMemberCheck | null | undefined) => {
    if (c === undefined) return t("rooms.reach.checking");
    if (c === null) return t("rooms.reach.failed");
    const p = reachProblem(c);
    const seen = dateOf(c.lastSeen);
    return p ? t(`rooms.reach.${p}` as never, { since: seen ? agoText(seen, now) : "" }) : t("rooms.reach.ok");
  };
  const keys = Object.keys(picked);
  const ready = name.trim() !== "" && keys.length > 0 && keys.every((k) => k.startsWith("c:") || picked[k] !== "");
  // Why Create can't be pressed yet (工单 #291 #37).
  const whyOff = ready ? "" : name.trim() === "" ? t("rooms.why.name") : keys.length === 0 ? t("rooms.why.members") : t("rooms.why.project");
  const create = async (e: FormEvent) => {
    e.preventDefault();
    if (!ready || busy) return;
    setBusy(true);
    setError("");
    try {
      const members = keys.map((k) => member(k));
      // Asked again as the room is made: one that may not take its turn is named first, and the room is made only
      // when the owner makes it again knowing that.
      const bad = unreachableKey(await check(members));
      if (bad !== "" && bad !== warned) {
        setWarned(bad);
        setBusy(false);
        return;
      }
      const r = await local.createRoom({
        name: name.trim(),
        mode,
        maxRounds,
        defaultSpeaker: mode === RoomMode.DESIGNATED ? keys[0] ?? "" : "",
        speakerOrder: mode === RoomMode.ROUNDTABLE ? keys : [],
        members,
      });
      st.set({ sheet: null, selection: { kind: "room", machineId: r.hostMachineId, roomId: r.roomId } });
    } catch (err) {
      setError(errorText(err));
    }
    setBusy(false);
  };
  return (
    <form onSubmit={create}>
      <h3 id="sheet-title">{t("rooms.new")}</h3>
      <p className="sub">{t("rooms.newSub")}</p>
      <div className="fgroup">
        <div className="frow">
          <label className="fl" htmlFor="room-name">{t("rooms.name")}</label>
          <span className="fv"><input id="room-name" className="field" style={{ width: 260 }} maxLength={64} value={name} onChange={(e) => setName(e.target.value)} /></span>
        </div>
        <div className="frow">
          <span className="fl">{t("rooms.mode")}</span>
          <span className="fv room-mode">
            <Segmented
              label={t("rooms.mode")}
              value={mode}
              onChange={setMode}
              options={[
                { value: RoomMode.MANUAL, label: t("rooms.manual") },
                { value: RoomMode.DESIGNATED, label: t("rooms.designated") },
                { value: RoomMode.PARALLEL, label: t("rooms.parallel") },
                { value: RoomMode.ROUNDTABLE, label: t("rooms.table") },
                { value: RoomMode.INDEPENDENT, label: t("rooms.independent") },
              ]}
            />
            {mode === RoomMode.ROUNDTABLE && (
              <Picker size="sm" label={t("rooms.maxRounds")} value={maxRounds} onChange={setMaxRounds}
                options={Array.from({ length: 20 }, (_, i) => ({ value: i + 1, label: t("rooms.roundsN", { count: i + 1 }) }))} />
            )}
          </span>
        </div>
      </div>
      <p key={mode} className="sheet-note muted swap">
        {t(
          mode === RoomMode.ROUNDTABLE
            ? "rooms.tableNote"
            : mode === RoomMode.DESIGNATED
              ? "rooms.designatedNote"
              : mode === RoomMode.PARALLEL
                ? "rooms.parallelNote"
                : mode === RoomMode.INDEPENDENT
                  ? "rooms.independentNote"
                  : "rooms.manualNote",
        )}
      </p>
      <div className="fhead">{t("rooms.pick")}</div>
      <div className="fgroup room-pick" role="group" aria-label={t("rooms.pick")}>
        {bots.map((b, i) => {
          const on = b.key in picked;
          const c = checks[b.key];
          const projects = b.kind === "personal" ? [] : projectsOf(b);
          return (
            <div key={b.key} className={`frow room-pick-row ${on ? "on" : ""}`}>
              <Check id={`${pickId}-${i}`} on={on} label={b.name} set={() => toggle(b)} />
              <BotFace b={b} size={24} still />
              {/* The name is the tick's label: a click on it ticks, and the keyboard has the tick itself (工单 #291 #55). */}
              <label className="ft" htmlFor={`${pickId}-${i}`}>
                <span>{b.name}</span>
                <span className="fdesc">{b.state.word}</span>
                {on && <span className={`fdesc room-reach ${c === undefined ? "checking" : c && !reachProblem(c) ? "" : "warn"}`}>{reachWords(c)}</span>}
              </label>
              {on && b.kind !== "personal" && (
                projects.length ? (
                  <Picker size="sm" label={t("rooms.projectOf", { name: b.name })} value={picked[b.key]} onChange={(v) => setPicked({ ...picked, [b.key]: v })}
                    options={projects.map((p) => ({ value: p.projectId, label: projectTitle(p) }))} />
                ) : <span className="warn">{t("rooms.noProject")}</span>
              )}
            </div>
          );
        })}
      </div>
      {warned && (
        <p className="warn" role="alert">
          {t("rooms.mayNotTakeTurn", { names: keys.filter((k) => warned.split(" ").includes(k)).map((k) => member(k).name || k).join("、") })}
        </p>
      )}
      {error && <p className="err" role="alert">{error}</p>}
      <div className="sheet-foot">
        <WhyOff id="room-why" why={whyOff} />
        <button type="button" className="btn" onClick={close}>{t("rooms.cancel")}</button>
        <button type="submit" className="btn primary" disabled={!ready || busy} title={whyOff || undefined} aria-describedby={whyOff ? "room-why" : undefined}>{busy ? t("rooms.creating") : t(warned ? "rooms.createAnyway" : "rooms.create")}</button>
      </div>
    </form>
  );
}

import { create } from "@bufbuild/protobuf";
import { timestampFromDate } from "@bufbuild/protobuf/wkt";
import { ClientSchema, GetStatusResponseSchema, MachineSchema, ProjectRefSchema, ProjectSchema, WatchResponseSchema, type WatchResponse } from "@aide/proto/local";
import { SessionCursorSchema, SessionStatus } from "@aide/proto/session";
import { describe, expect, test } from "vitest";
import { isActive, needsAttention } from "./sessions";
import { applyWatch, emptyWorld, stateKnown, unreachableMachines, withKnownState } from "./world";
import { at, session } from "./testing";

const msg = (m: Partial<WatchResponse>) => create(WatchResponseSchema, m as never);
const machine = (id: string, name: string, unreachable = "") => create(MachineSchema, { machineId: id, machineName: name, online: unreachable === "", unreachable });

describe("following Watch", () => {
  test("the first message is everything; changes replace in place, add, and remove", () => {
    let w = applyWatch(emptyWorld, msg({ reset: true, machines: [machine("m_b", "vps"), machine("m_a", "mac")], projects: [create(ProjectSchema, { machineId: "m_a", projectId: "demo" })] }));
    expect(w.loaded).toBe(true);
    expect(w.machines.map((m) => m.machineName)).toEqual(["mac", "vps"]); // as the lists sort them
    w = applyWatch(w, msg({ machines: [machine("m_b", "vps", "offline")], clients: [create(ClientSchema, { grantId: "g1", label: "bot" })] }));
    expect(w.machines[1].unreachable).toBe("offline");
    expect(w.clients.map((c) => c.label)).toEqual(["bot"]);
    w = applyWatch(w, msg({ removedProjects: [create(ProjectRefSchema, { machineId: "m_a", projectId: "demo" })], removedGrantIds: ["g1"] }));
    expect(w.projects).toEqual([]);
    expect(w.clients).toEqual([]);
  });

  test("a message that changes nothing keeps the world as it was (nothing renders again)", () => {
    const w = applyWatch(emptyWorld, msg({ reset: true, machines: [machine("m_a", "mac")] }));
    expect(applyWatch(w, msg({}))).toBe(w);
  });

  test("a reset replaces the lists but merges sessions, so older pages loaded stay", () => {
    const old = session("s_old", SessionStatus.IDLE, { updated: -86400 });
    const live = session("s_live", SessionStatus.RUNNING);
    let w = applyWatch(emptyWorld, msg({ reset: true, sessions: [live], machines: [machine("m_a", "mac")] }));
    w = { ...w, sessions: [...w.sessions, old] }; // a page the list scrolled to
    w = applyWatch(w, msg({ reset: true, sessions: [live] }));
    expect(w.machines).toEqual([]);
    expect(w.sessions.map((s) => s.sessionId).sort()).toEqual(["s_live", "s_old"]);
    w = applyWatch(w, msg({ deletedSessionIds: ["s_old"] }));
    expect(w.sessions.map((s) => s.sessionId)).toEqual(["s_live"]);
  });

  test("a reset on account switch or sign-out clears sessions and cursor", () => {
    const sA = session("s_a", SessionStatus.IDLE, { machine: "m_a" });
    const sB = session("s_b", SessionStatus.IDLE, { machine: "m_b" });
    const stA = create(GetStatusResponseSchema, { initialized: true, ownerId: "o_a" });
    const stOut = create(GetStatusResponseSchema, { initialized: true, ownerId: "o_a", signedOut: true });
    const stB = create(GetStatusResponseSchema, { initialized: true, ownerId: "o_b" });
    let w = applyWatch(emptyWorld, msg({ reset: true, status: stA, machines: [machine("m_a", "mac")], sessions: [sA], next: create(SessionCursorSchema, { updatedAt: timestampFromDate(at(-3600)), sessionId: "s_a" }) }));
    expect(w.sessions.map((s) => s.sessionId)).toEqual(["s_a"]);
    w = applyWatch(w, msg({ reset: true, status: stOut }));
    expect(w.sessions).toEqual([]);
    expect(w.next).toBeUndefined();
    w = applyWatch(emptyWorld, msg({ reset: true, status: stA, machines: [machine("m_a", "mac")], sessions: [sA] }));
    w = applyWatch(w, msg({ reset: true, status: stB, machines: [machine("m_b", "vps")], sessions: [sB] }));
    expect(w.sessions.map((s) => s.sessionId)).toEqual(["s_b"]);
  });

  test("a same-account reset drops ghost sessions deleted on reachable machines while keeping older pages and offline machines", () => {
    const st = create(GetStatusResponseSchema, { initialized: true, ownerId: "o_a" });
    const live = session("s_live", SessionStatus.RUNNING, { machine: "m_a", updated: -60 });
    const ghost = session("s_ghost", SessionStatus.IDLE, { machine: "m_a", updated: -120 });
    const olderPage = session("s_older", SessionStatus.IDLE, { machine: "m_a", updated: -86400 });
    const offline = session("s_off", SessionStatus.IDLE, { machine: "m_b", updated: -100 });
    let w = applyWatch(emptyWorld, msg({
      reset: true,
      status: st,
      machines: [machine("m_a", "mac"), machine("m_b", "vps")],
      sessions: [live, ghost, offline],
    }));
    w = { ...w, sessions: [...w.sessions, olderPage] };
    // Reconnect with a cursor between ghost (-120) and olderPage (-86400): ghost is dropped, olderPage & offline stay.
    const cursor = create(SessionCursorSchema, { updatedAt: timestampFromDate(at(-3600)), sessionId: "s_cursor" });
    w = applyWatch(w, msg({
      reset: true,
      status: st,
      machines: [machine("m_a", "mac"), machine("m_b", "vps", "offline")],
      sessions: [live],
      next: cursor,
    }));
    expect(w.sessions.map((s) => s.sessionId).sort()).toEqual(["s_live", "s_off", "s_older"]);
    // Reconnect with no next cursor (all sessions on reachable m_a returned): olderPage also gone from m_a -> dropped.
    w = applyWatch(w, msg({
      reset: true,
      status: st,
      machines: [machine("m_a", "mac"), machine("m_b", "vps", "offline")],
      sessions: [live],
    }));
    expect(w.sessions.map((s) => s.sessionId).sort()).toEqual(["s_live", "s_off"]);
    // When m_b is removed from machines (no longer offline, gone completely), its sessions are dropped on reset too.
    w = applyWatch(w, msg({
      reset: true,
      status: st,
      machines: [machine("m_a", "mac")],
      sessions: [live],
    }));
    expect(w.sessions.map((s) => s.sessionId)).toEqual(["s_live"]);
    // Incremental removedMachineIds also prunes sessions of that machine.
    w = applyWatch(w, msg({ removedMachineIds: ["m_a"] }));
    expect(w.sessions).toEqual([]);
  });

  test("a session on a machine that cannot be read has no known state", () => {
    const s = session("s_x", SessionStatus.RUNNING);
    s.machineId = "m_b";
    const w = applyWatch(emptyWorld, msg({ reset: true, machines: [machine("m_a", "mac"), machine("m_b", "vps", "offline")] }));
    expect(stateKnown(s, w.machines)).toBe(false);
    expect(unreachableMachines(w.machines).map((u) => [u.machineName, u.error])).toEqual([["vps", "offline"]]);
    s.machineId = "m_a";
    expect(stateKnown(s, w.machines)).toBe(true);
  });

  test("shown with its state unknown: neither in progress nor needing the owner", () => {
    const running = session("s_r", SessionStatus.RUNNING);
    const asking = session("s_q", SessionStatus.WAITING_INPUT);
    const archived = session("s_a", SessionStatus.ARCHIVED);
    for (const s of [running, asking, archived]) s.machineId = "m_b";
    const ok = [machine("m_b", "vps")];
    expect(withKnownState([running], ok)[0]).toBe(running);
    const [r, q, a] = withKnownState([running, asking, archived], [machine("m_b", "vps", "offline")]);
    expect([r.status, q.status]).toEqual([SessionStatus.UNSPECIFIED, SessionStatus.UNSPECIFIED]);
    expect([isActive(r), needsAttention(q)]).toEqual([false, false]);
    expect(a).toBe(archived); // archived stays archived
    expect(withKnownState([running, asking], [machine("m_b", "vps", "offline")])[0]).toBe(r); // the same one, so its row is not drawn again
  });
});

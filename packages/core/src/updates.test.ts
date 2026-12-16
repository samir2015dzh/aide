import { create } from "@bufbuild/protobuf";
import { MachineSchema, type Machine } from "@aide/proto/local";
import { AgentUpdateState, DSHBridgeState } from "@aide/proto/machine";
import { describe, expect, test } from "vitest";
import { pendingUpdates } from "./updates";

function machine(id: string, agents: object[], over: object = {}): Machine {
  return create(MachineSchema, { machineId: id, machineName: id, online: true, status: { agents, version: "0.2.32" }, ...over } as never);
}

const claudeOut = { name: "claude", available: true, version: "2.1.333", update: { state: AgentUpdateState.AVAILABLE, latest: "2.1.348" } };

describe("pendingUpdates (所有者 2026-12-16, 样式 A)", () => {
  test("an agent's new version, DSH's plugin out of date and Aide's release, on a machine online", () => {
    const dsh = { name: "deepseek", available: true, version: "1.4.0", dshBridge: { state: DSHBridgeState.DSH_BRIDGE_STATE_RUNNING, version: "0.3.1", latestVersion: "0.3.2" } };
    const current = { name: "codex", available: true, version: "1.0.0", update: { state: AgentUpdateState.CURRENT, latest: "1.0.0" } };
    const withAide = machine("work-pc", [], { status: { agents: [claudeOut, current, dsh], version: "0.2.32", selfUpdate: { available: "0.2.33" } } });
    expect(pendingUpdates([withAide]).map((u) => [u.kind, u.agent, u.from, u.to])).toEqual([
      ["agent", "claude", "2.1.333", "2.1.348"],
      ["dshPlugin", "deepseek", "0.3.1", "0.3.2"],
      ["aide", "", "0.2.32", "0.2.33"],
    ]);
  });

  test("nothing that can't be done now: off, unreachable, hidden, an Aide that waits or updates with the app", () => {
    expect(pendingUpdates([machine("home-pc", [claudeOut], { online: false })])).toEqual([]);
    expect(pendingUpdates([machine("home-pc", [claudeOut], { unreachable: "no answer" })])).toEqual([]);
    expect(pendingUpdates([machine("work-pc", [{ ...claudeOut, hidden: true }])])).toEqual([]);
    expect(pendingUpdates([machine("work-pc", [], { status: { version: "0.2.32", selfUpdate: { available: "0.2.33", waiting: "0.2.33" } } })])).toEqual([]);
    expect(pendingUpdates([machine("work-pc", [], { status: { version: "0.2.32", selfUpdate: { available: "0.2.33", unsupported: "app" } } })])).toEqual([]);
  });
});

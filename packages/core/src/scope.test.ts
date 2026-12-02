import { create } from "@bufbuild/protobuf";
import { ClientSchema, ProjectSchema } from "@aide/proto/local";
import { describe, expect, test } from "vitest";
import { defaultScope, longLived, scopeComplete, scopeOfClient, scopeSpec } from "./scope";

describe("scope", () => {
  test("a star means all", () => {
    const c = create(ClientSchema, { spec: { machineIds: ["*"], projectIds: ["*"], agents: ["*"] } });
    const s = scopeOfClient(c, []);
    expect(s.allProjects).toBe(true);
    expect(s.allAgents).toBe(true);
    expect(scopeSpec(s).agents).toEqual(["*"]);

    const p = create(ProjectSchema, { machineId: "m1", projectId: "app" });
    c.spec!.machineIds = ["m1"];
    c.spec!.projectIds = ["app"];
    c.spec!.agents = ["claude"];
    const n = scopeOfClient(c, [p]);
    expect(n.allProjects).toBe(false);
    expect(n.allAgents).toBe(false);
    expect([...n.projects]).toEqual(["m1/app"]);
    expect([...n.agents]).toEqual(["claude"]);
  });

  test("a new grant is for every coding agent", () => {
    expect(scopeSpec(defaultScope()).agents).toEqual(["*"]);
  });

  test("a new grant is long-lived, and may not run commands", () => {
    const spec = scopeSpec(defaultScope());
    expect([spec.ttlDays, spec.machineExec]).toEqual([0, false]);
  });

  test("changing a grant keeps it long-lived, or not, and whether it may run commands", () => {
    const long = create(ClientSchema, { expiresAt: { seconds: 253_402_300_799n }, spec: { agents: ["*"], machineExec: true } });
    expect(longLived(long)).toBe(true);
    expect(scopeSpec(scopeOfClient(long, [])).ttlDays).toBe(0);
    expect(scopeSpec(scopeOfClient(long, [])).machineExec).toBe(true);
    const dated = create(ClientSchema, { expiresAt: { seconds: 1_900_000_000n }, spec: { agents: ["*"] } });
    expect(longLived(dated)).toBe(false);
    expect(scopeSpec(scopeOfClient(dated, [])).ttlDays).toBe(30);
    expect(scopeSpec(scopeOfClient(dated, [])).machineExec).toBe(false);
  });

  test("the spec a scope asks for", () => {
    const s = { ...defaultScope(), projects: new Set(["m2/web", "m1/app"]), allAgents: false, agents: new Set(["codex", "claude"]) };
    expect(scopeComplete(s)).toBe(true);
    const spec = scopeSpec(s);
    expect([spec.machineIds, spec.projectIds, spec.agents, spec.ttlDays]).toEqual([
      ["m1", "m2"],
      ["app", "web"],
      ["claude", "codex"],
      0,
    ]);
    expect(scopeSpec({ ...s, allProjects: true }).machineIds).toEqual([]);
    expect(scopeComplete(defaultScope())).toBe(false);
    expect(scopeComplete({ ...s, agents: new Set() })).toBe(false);
    // Every coding agent, including ones installed later: a star, complete without any named.
    expect(scopeSpec({ ...s, allAgents: true }).agents).toEqual(["*"]);
    expect(scopeComplete({ ...s, allAgents: true, agents: new Set() })).toBe(true);
  });

  test("preserves offline machines and unloaded project IDs when editing/renewing a grant", () => {
    const c = create(ClientSchema, { spec: { machineIds: ["m1", "m2"], projectIds: ["app", "web"], agents: ["claude", "custom-acp"] } });
    // Only m1 is online/loaded; m2 is offline so its project "web" is absent from projects[].
    const p1 = create(ProjectSchema, { machineId: "m1", projectId: "app" });
    const sc = scopeOfClient(c, [p1]);
    expect(scopeComplete(sc)).toBe(true);
    const out = scopeSpec(sc);
    expect(out.machineIds).toEqual(["m1", "m2"]);
    expect(out.projectIds).toEqual(["app", "web"]);
    expect(out.agents).toEqual(["claude", "custom-acp"]);
  });
});

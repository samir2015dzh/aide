import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { buildProjectSlots, clusterKey, projectKey } from "./projectSlots.ts";

describe("buildProjectSlots (LinkMap per-machine project clustering)", () => {
  const m1 = { machineId: "m1", machineName: "laptop-1", online: true, local: true };
  const m2 = { machineId: "m2", machineName: "desktop-2", online: true, local: false };

  it("keeps <= 2 idle projects inline so small setups stay directly clickable", () => {
    const res = buildProjectSlots({
      machines: [m1, m2],
      projects: [
        { machineId: "m1", projectId: "demo", name: "demo" },
        { machineId: "m2", projectId: "billing", name: "billing", agents: ["deepseek"] },
      ],
      live: [],
      only: false,
    });
    assert.equal(res.overflow.length, 0);
    assert.deepEqual(
      res.slots.map((s) => (s.kind === "project" ? s.project.key : s.key)),
      [projectKey("m1", "demo"), projectKey("m2", "billing")],
    );
  });

  it("folds >= 3 idle projects per machine into one cluster card while floating live projects out", () => {
    const res = buildProjectSlots({
      machines: [m1, m2],
      projects: [
        { machineId: "m1", projectId: "workspace", name: "workspace", agents: ["claude"] },
        { machineId: "m1", projectId: "frontend", name: "frontend", agents: ["antigravity"] },
        { machineId: "m1", projectId: "docs", name: "docs", agents: ["deepseek"] },
        { machineId: "m1", projectId: "notes", name: "notes", agents: ["deepseek"] },
        { machineId: "m1", projectId: "tooling", name: "tooling" },
        { machineId: "m1", projectId: "rust-demo", name: "rust-demo" },
        { machineId: "m2", projectId: "aide", name: "aide", agents: ["deepseek"] },
        { machineId: "m2", projectId: "backend", name: "backend", agents: ["claude"] },
        { machineId: "m2", projectId: "blog", name: "tech-blog" },
        { machineId: "m2", projectId: "ops", name: "infra-ops" },
      ],
      live: [
        { machineId: "m1", projectId: "frontend", agent: "antigravity" },
        { machineId: "m2", projectId: "aide", agent: "deepseek" },
      ],
      only: false,
    });
    assert.equal(res.overflow.length, 0);
    assert.equal(res.slots.length, 4);
    assert.equal(res.slots[0].kind, "project");
    assert.equal(res.slots[0].project.name, "frontend");
    assert.equal(res.slots[1].kind, "cluster");
    assert.equal(res.slots[1].key, clusterKey("m1"));
    assert.equal(res.slots[1].hasActive, true);
    assert.equal(res.slots[1].projects.length, 5);
    assert.equal(res.slots[2].kind, "project");
    assert.equal(res.slots[2].project.name, "aide");
    assert.equal(res.slots[3].kind, "cluster");
    assert.equal(res.slots[3].key, clusterKey("m2"));
    assert.equal(res.slots[3].hasActive, true);
    assert.equal(res.slots[3].projects.length, 3);
  });

  it("floats a picked project out of its cluster so its filter state stays visible on the map", () => {
    const res = buildProjectSlots({
      machines: [m1],
      projects: [
        { machineId: "m1", projectId: "a", name: "A" },
        { machineId: "m1", projectId: "b", name: "B" },
        { machineId: "m1", projectId: "c", name: "C" },
        { machineId: "m1", projectId: "d", name: "D" },
      ],
      live: [],
      only: false,
      pick: projectKey("m1", "c"),
    });
    assert.equal(res.slots.length, 2);
    assert.equal(res.slots[0].kind, "project");
    assert.equal(res.slots[0].project.projectId, "c");
    assert.equal(res.slots[1].kind, "cluster");
    assert.equal(res.slots[1].hasActive, true);
    assert.deepEqual(
      res.slots[1].projects.map((p) => p.projectId),
      ["a", "b", "d"],
    );
  });

  it("tightens idle folding to >= 2 per machine when total slots across many machines would exceed maxSlots", () => {
    const machines = [1, 2, 3, 4].map((i) => ({ machineId: `m${i}`, machineName: `pc-${i}`, online: true, local: i === 1 }));
    const projects = machines.flatMap((m) => [
      { machineId: m.machineId, projectId: "p1", name: "p1" },
      { machineId: m.machineId, projectId: "p2", name: "p2" },
    ]);
    const res = buildProjectSlots({ machines, projects, live: [], only: false, maxSlots: 6 });
    assert.equal(res.overflow.length, 0);
    assert.equal(res.slots.length, 4);
    assert.ok(res.slots.every((s) => s.kind === "cluster" && s.projects.length === 2));
  });
});

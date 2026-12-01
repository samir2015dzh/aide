import assert from "node:assert/strict";
import { test } from "node:test";
import { unwell, urlProblem } from "./wakeLogic.ts";

test("工单 #228: a webhook URL's problem is said as it is typed", () => {
  assert.equal(urlProblem(""), undefined);
  assert.equal(urlProblem("https://agent-host.example.ts.net/aide/doorbell"), undefined);
  assert.equal(urlProblem("http://agent-host.example.ts.net/aide/doorbell")?.code, "not_https");
  assert.equal(urlProblem("http://127.0.0.1:8080/hook"), undefined); // the relay's to judge
  assert.equal(urlProblem("agent-host.example.ts.net/aide")?.code, "invalid");
  assert.equal(urlProblem("https://user:pw@example.com/hook")?.code, "credentials_in_url");
});

test("工单 #229: a doorbell broken or failing needs the owner; one that is on doesn't", () => {
  assert.equal(unwell({ state: "on" }), false);
  assert.equal(unwell({ state: "broken" }), true);
  assert.equal(unwell({ state: "failing" }), true);
});

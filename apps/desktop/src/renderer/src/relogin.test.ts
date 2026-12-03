import { test } from "node:test";
import assert from "node:assert/strict";
import { accountKey, goneModel, reloginOf, reloginShown, reloginWaiting, signsInFromAide } from "./relogin.ts";

const agent = (over: object) => ({ name: "claude", available: true, loggedIn: true, loginUnconfirmed: false, signedInAs: "", ...over }) as never;

test("signsInFromAide: only an installed agent Aide signs in itself", () => {
  assert.equal(signsInFromAide(agent({ capabilities: { loginInAide: true } })), true);
  assert.equal(signsInFromAide(agent({ capabilities: { loginInAide: false } })), false);
  assert.equal(signsInFromAide(agent({ available: false, capabilities: { loginInAide: true } })), false);
});

test("accountKey: the account it names, signed out, or that it names none — never blank", () => {
  assert.equal(accountKey(agent({ signedInAs: "a@example.com" })), "relogin.as");
  assert.equal(accountKey(agent({ loggedIn: false })), "relogin.signedOut");
  assert.equal(accountKey(agent({})), "relogin.unsaidClaude");
  assert.equal(accountKey(agent({ name: "antigravity" })), "relogin.unsaidAntigravity");
  assert.equal(accountKey(agent({ name: "antigravity", loggedIn: false, loginUnconfirmed: true })), "relogin.unsaidAntigravity");
});

test("reloginOf: a plain sign-in is not a relogin", () => {
  assert.equal(reloginOf({ login: { state: 1, relogin: false } } as never), undefined);
  assert.equal(reloginWaiting({ login: { state: 1, relogin: true } } as never), true);
  assert.equal(reloginWaiting({ login: { state: 2, relogin: true } } as never), false);
});

test("goneModel: said while the default is still the model the new account dropped", () => {
  const a = (model: string, state = 2) => ({ login: { state, relogin: true, modelGone: "gemini-neon" }, defaults: { model } }) as never;
  assert.equal(goneModel(a("gemini-neon")), "gemini-neon");
  assert.equal(goneModel(a("gemini-hydrogen")), "");
  assert.equal(goneModel(a("gemini-neon", 1)), "");
  assert.equal(goneModel({ login: { state: 2, relogin: true, modelGone: "" }, defaults: { model: "x" } } as never), "");
});

test("reloginShown: under way, or ended within half an hour", () => {
  const now = new Date("2026-12-03T10:00:00Z");
  const ended = (iso: string) => ({ login: { state: 2, relogin: true, endedAt: { seconds: BigInt(Date.parse(iso) / 1000), nanos: 0 } } }) as never;
  assert.ok(reloginShown({ login: { state: 1, relogin: true } } as never, now));
  assert.ok(reloginShown(ended("2026-12-03T09:45:00Z"), now));
  assert.equal(reloginShown(ended("2026-12-03T09:00:00Z"), now), undefined);
  assert.equal(reloginShown({ login: { state: 1, relogin: false } } as never, now), undefined);
});

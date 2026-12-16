import assert from "node:assert/strict";
import { test } from "node:test";
import { againDiffers } from "./passwords.ts";

test("the new password typed again is said to differ as soon as it does (工单 #291 #41)", () => {
  assert.equal(againDiffers("staple", ""), false, "nothing typed yet");
  assert.equal(againDiffers("staple", "sta"), false, "on its way");
  assert.equal(againDiffers("staple", "stb"), true, "already another");
  assert.equal(againDiffers("staple", "staple"), false);
  assert.equal(againDiffers("staple", "staple!"), true, "longer");
  assert.equal(againDiffers("", "x"), true, "no new password, but one typed again");
});

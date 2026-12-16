import assert from "node:assert/strict";
import { test } from "node:test";
import { toastLife, toastLook } from "./toast.ts";

test("a failed action's toast warns; a done one's has its check", () => {
  assert.deepEqual(toastLook("error"), { icon: "warn", cls: "fail", role: "alert" });
  assert.deepEqual(toastLook(undefined), { icon: "check", cls: "", role: "status" });
});

test("a failure's toast stays longest, one with an undo longer than a plain done one (工单 #291 #34)", () => {
  assert.equal(toastLife(undefined, false), 5_200);
  assert.ok(toastLife(undefined, true) > toastLife(undefined, false));
  assert.ok(toastLife("error", false) > toastLife(undefined, true));
});

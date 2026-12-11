import assert from "node:assert/strict";
import { test } from "node:test";
import { toastLook } from "./toast.ts";

test("a failed action's toast warns; a done one's has its check", () => {
  assert.deepEqual(toastLook("error"), { icon: "warn", cls: "fail", role: "alert" });
  assert.deepEqual(toastLook(undefined), { icon: "check", cls: "", role: "status" });
});

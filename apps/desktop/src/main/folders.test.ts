import assert from "node:assert/strict";
import { test } from "node:test";
import { openableFolder } from "./folders.ts";

test("#297 #36 a page opens a folder by its whole path, on Windows never a network one", () => {
  for (const dir of ["C:\\Users\\me\\proj", "D:/work", "\\Users\\me"]) assert.ok(openableFolder(dir, true), dir);
  for (const dir of ["\\\\server\\share", "//server/share", "\\\\?\\UNC\\server\\share", "\\/server/share", "proj", "", 3, undefined]) assert.ok(!openableFolder(dir, true), String(dir));
  assert.ok(openableFolder("/home/me/proj", false));
  assert.ok(!openableFolder("proj", false));
  assert.ok(!openableFolder(null, false));
});

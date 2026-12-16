import { test } from "node:test";
import assert from "node:assert/strict";
import { placeOnDisplays } from "./windowPlace.ts";

const least = { width: 560, height: 620 };
const primary = { x: 0, y: 0, width: 1920, height: 1040 };
const right = { x: 1920, y: 0, width: 1440, height: 860 };

test("placeOnDisplays: nothing saved or malformed, the usual place", () => {
  assert.equal(placeOnDisplays(undefined, [primary], least), undefined);
  assert.equal(placeOnDisplays({ bounds: { x: 0, y: 0, width: "a", height: 1 } }, [primary], least), undefined);
  assert.equal(placeOnDisplays({ bounds: { x: NaN, y: 0, width: 800, height: 700 } }, [primary], least), undefined);
});

test("placeOnDisplays: on a display, kept as it was, maximised too", () => {
  const bounds = { x: 100, y: 80, width: 1240, height: 800 };
  assert.deepEqual(placeOnDisplays({ bounds, maximized: true }, [primary], least), { bounds, maximized: true });
  assert.deepEqual(placeOnDisplays({ bounds: { ...bounds, x: 2000 } }, [primary, right], least), { bounds: { ...bounds, x: 2000, y: 60 }, maximized: false });
});

test("placeOnDisplays: its display gone, the usual place", () => {
  assert.equal(placeOnDisplays({ bounds: { x: 2000, y: 80, width: 1240, height: 800 } }, [primary], least), undefined);
  // A sliver left on the display is not enough to grab.
  assert.equal(placeOnDisplays({ bounds: { x: 1850, y: 80, width: 1240, height: 800 } }, [primary], least), undefined);
});

test("placeOnDisplays: partly off, moved and shrunk onto the display it overlaps most; never under the least size", () => {
  assert.deepEqual(placeOnDisplays({ bounds: { x: 1500, y: -50, width: 1240, height: 800 } }, [primary], least)?.bounds, { x: 680, y: 0, width: 1240, height: 800 });
  assert.deepEqual(placeOnDisplays({ bounds: { x: 2100, y: 10, width: 1600, height: 1000 } }, [primary, right], least)?.bounds, { x: 1920, y: 0, width: 1440, height: 860 });
  assert.deepEqual(placeOnDisplays({ bounds: { x: 10, y: 10, width: 300, height: 200 } }, [primary], least)?.bounds, { x: 10, y: 10, width: 560, height: 620 });
});

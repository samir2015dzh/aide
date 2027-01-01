import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { cardRoom, conversationMin, layoutOf, listWidth, sideFits, sidebarWidth, widthTier, type Peek } from "./layout.ts";

const at = (width: number, peek: Peek = null, sidebar = true, inspector = true, listed = false) =>
  layoutOf({ width, peek, sidebar, inspector }, { listed });
const both = sidebarWidth + conversationMin + cardRoom; // 1128
const sidebarOnly = sidebarWidth + conversationMin; // 840

test("layoutOf: wide, both sit beside the conversation as the person chose", () => {
  assert.deepEqual(at(1240), { sidebar: "docked", card: "docked" });
  assert.deepEqual(at(both), { sidebar: "docked", card: "docked" });
  assert.deepEqual(at(1240, null, false, false), { sidebar: "hidden", card: "hidden" });
});

test("layoutOf: narrowing, the card gives way first, then the sidebar: hidden, no rail of icons (工单 #141)", () => {
  assert.deepEqual(at(both - 1), { sidebar: "docked", card: "hidden" });
  assert.deepEqual(at(sidebarOnly), { sidebar: "docked", card: "hidden" });
  assert.deepEqual(at(sidebarOnly - 1), { sidebar: "hidden", card: "hidden" });
  assert.deepEqual(at(480), { sidebar: "hidden", card: "hidden" });
});

test("layoutOf: with the sidebar hidden, the page has its room: the card keeps its place beside the conversation", () => {
  // The conversation and the card alone (848, as wide as they are drawn: 工单 #291 #57).
  const alone = conversationMin + cardRoom;
  assert.deepEqual(at(both - 1, null, false), { sidebar: "hidden", card: "docked" });
  assert.deepEqual(at(alone, null, false), { sidebar: "hidden", card: "docked" });
  assert.deepEqual(at(alone - 1, null, false), { sidebar: "hidden", card: "hidden" });
  assert.deepEqual(at(sidebarOnly - 1, null, false), { sidebar: "hidden", card: "hidden" });
});

test("layoutOf: what gave way, asked for, shows over the conversation", () => {
  assert.deepEqual(at(700, "sidebar"), { sidebar: "over", card: "hidden" });
  assert.deepEqual(at(700, "card"), { sidebar: "hidden", card: "over" });
  // A peek also holds against the person's own choice: it is what they asked for now.
  assert.deepEqual(at(700, "sidebar", false), { sidebar: "over", card: "hidden" });
  // Between the sidebar's room and both, the card is over the conversation, the sidebar beside it.
  assert.deepEqual(at(1000, "card"), { sidebar: "docked", card: "over" });
});

test("layoutOf: a peek of what fits beside the conversation changes nothing", () => {
  assert.deepEqual(at(1240, "sidebar", false), { sidebar: "hidden", card: "docked" });
  assert.deepEqual(at(1240, "card", true, false), { sidebar: "docked", card: "hidden" });
});

test("layoutOf: when TaskColumn is open (listed), standard laptop widths yield the right card so Chat keeps its reading room", () => {
  assert.deepEqual(at(1280, null, true, true, true), { sidebar: "docked", card: "hidden" });
  assert.deepEqual(at(1360, null, true, true, true), { sidebar: "docked", card: "hidden" });
  assert.deepEqual(at(1280, "card", true, true, true), { sidebar: "docked", card: "over" });
  assert.deepEqual(at(both + listWidth, null, true, true, true), { sidebar: "docked", card: "docked" });
  assert.deepEqual(at(1440, null, true, true, true), { sidebar: "docked", card: "docked" });
});

test("sideFits: a side chat sits beside the conversation where the card, which can wait, would not", () => {
  const fits = (width: number, sidebar: boolean, listed: boolean) => sideFits({ width, peek: null, sidebar, inspector: true }, listed);
  assert.equal(at(1360, null, true, true, true).card, "hidden");
  assert.ok(fits(1360, true, true));
  assert.ok(!fits(1280, true, true));
  assert.ok(fits(1280, false, true));
  assert.ok(fits(1008, true, false) && !fits(1007, true, false));
});

test("widthTier: the layout at a width's tier is the layout at the width, whatever was chosen (工单 #291 #27)", () => {
  const peeks: Peek[] = [null, "sidebar", "card"];
  for (let width = 0; width <= 2200; width++) {
    const tier = widthTier(width);
    assert.ok(tier <= width);
    for (const peek of peeks)
      for (const sidebar of [true, false])
        for (const inspector of [true, false])
          for (const listed of [true, false]) {
            assert.deepEqual(layoutOf({ width: tier, peek, sidebar, inspector }, { listed }), layoutOf({ width, peek, sidebar, inspector }, { listed }), `${width}`);
            assert.equal(sideFits({ width: tier, peek, sidebar, inspector }, listed), sideFits({ width, peek, sidebar, inspector }, listed), `${width}`);
          }
  }
  // Few tiers: dragging the window's edge crosses one now and then, not at every pixel.
  assert.equal(new Set(Array.from({ length: 2201 }, (_, w) => widthTier(w))).size, 10);
});

test("the widths counted are the widths drawn: the sidebar, the list column, the docked card (工单 #291 #56 #57)", () => {
  const css = fs.readFileSync(new URL("./styles/fluent-tokens.css", import.meta.url), "utf8");
  const token = (name: string) => Number(new RegExp(`${name}:\\s*(\\d+)px`).exec(css)?.[1]);
  assert.equal(sidebarWidth, token("--size-nav-pane"));
  assert.equal(listWidth, token("--size-list-pane"));
  // The card docks in the list pane's width (.dwrap.dock .insp-col).
  assert.equal(cardRoom, token("--size-list-pane"));
});

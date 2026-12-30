import { useLayoutEffect, useRef, type RefObject } from "react";
import { motionOff } from "../motion";

// How the lists and the conversations of these pages move, with the app's own times (motion.css) and only what costs no
// layout: a place (transform) and how solid a thing is (opacity). Nothing does with motion off.

const timing = (): KeyframeAnimationOptions => {
  const css = getComputedStyle(document.documentElement);
  return { duration: Number.parseFloat(css.getPropertyValue("--duration-normal")) || 200, easing: css.getPropertyValue("--ease-fluent").trim() || "ease-out" };
};

/**
 * Rows that take new places glide there, and one that comes in fades in, instead of jumping: `order` says what is
 * listed, in turn (each carries its own as data-row). As the list opens nothing moves.
 */
export function useRowMotion(box: RefObject<HTMLElement | null>, order: string) {
  const was = useRef<Map<string, [number, number]> | null>(null);
  useLayoutEffect(() => {
    const rows = [...(box.current?.querySelectorAll<HTMLElement>("[data-row]") ?? [])];
    const before = was.current;
    was.current = rows.length ? new Map(rows.map((r) => [r.dataset.row!, [r.offsetLeft, r.offsetTop]])) : null;
    if (!before || motionOff()) return;
    const how = timing();
    for (const r of rows) {
      const from = before.get(r.dataset.row!);
      if (!from) r.animate([{ opacity: 0, transform: "translateY(-4px)" }, { opacity: 1, transform: "none" }], how);
      else if (from[0] !== r.offsetLeft || from[1] !== r.offsetTop) r.animate([{ transform: `translate(${from[0] - r.offsetLeft}px, ${from[1] - r.offsetTop}px)` }, { transform: "none" }], how);
    }
  }, [order]); // eslint-disable-line react-hooks/exhaustive-deps
}

/**
 * A conversation's messages: one that comes in rises into its place (each carries its id as data-msg); another
 * conversation's fade in together, in the place of the ones before.
 */
export function useArrivals(box: RefObject<HTMLElement | null>, ids: readonly string[]) {
  const known = useRef<ReadonlySet<string>>(new Set());
  useLayoutEffect(() => {
    const before = known.current;
    known.current = new Set(ids);
    const fresh = ids.filter((id) => !before.has(id));
    if (fresh.length === 0 || !box.current || motionOff()) return;
    const how = timing();
    if (fresh.length === ids.length) return void box.current.animate([{ opacity: 0 }, { opacity: 1 }], how);
    for (const id of fresh) box.current.querySelector(`[data-msg="${CSS.escape(id)}"]`)?.animate([{ opacity: 0, transform: "translateY(8px)" }, { opacity: 1, transform: "none" }], how);
  }, [ids.join()]); // eslint-disable-line react-hooks/exhaustive-deps
}

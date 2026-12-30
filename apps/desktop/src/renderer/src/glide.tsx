import { Component, useLayoutEffect, useRef, type ReactNode, type RefObject } from "react";
import { LEAVE_MS, motionOff } from "./motion";

// What moves from where it was to where it is (the owner, 2026-12-30: 更美观流畅一点): the mark of what is chosen, the
// rows of a list, a menu that goes. React puts things at their new place at once; here they are drawn from the old one
// with a transform, the compositor's work alone, so nothing is laid out on the way.

const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
let spring: KeyframeAnimationOptions | undefined;
/** The app's spring (motion.css) for the Web Animations here. */
const springs = () => (spring ??= { id: "glide", duration: parseFloat(css("--duration-slow")) || 250, easing: css("--spring") || "ease-out" });
const settle = (el: Element) => el.getAnimations().forEach((a) => a.id === "glide" && a.cancel());

/** Where the thumb of each group last was, and when it went. */
const thumbs = new Map<string, { at: DOMRect; went: number }>();

/**
 * The mark of the one chosen among several (a segment's thumb, a row's bar), drawn inside that one: when another is
 * chosen, it glides over from where it was. `group` names the several.
 */
export function Thumb({ group, className }: { group: string; className: string }) {
  const ref = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    const last = thumbs.get(group);
    thumbs.delete(group);
    // It went in this very commit: chosen elsewhere, not opened anew.
    if (last && performance.now() - last.went < 50 && !motionOff()) {
      el.style.animation = "none"; // how a first one comes in
      const to = el.getBoundingClientRect();
      if (last.at.width && to.width && to.height)
        el.animate(
          { transformOrigin: ["0 0", "0 0"], transform: [`translate(${last.at.left - to.left}px,${last.at.top - to.top}px) scale(${last.at.width / to.width},${last.at.height / to.height})`, "none"] },
          springs(),
        );
    }
    return () => void thumbs.set(group, { at: el.getBoundingClientRect(), went: performance.now() });
  }, [group]);
  return <span ref={ref} className={className} aria-hidden="true" />;
}

/** The farthest one is seen to come from: a row from the other end of a long list does not fly across it. */
const FAR = 240;

/**
 * The rows of a list in the box `of`, each with its own `data-glide`: when `order` changes, those that stay glide to
 * their new place and a new one fades in. What stands before the first space of `order` is how the list is laid out;
 * when that changes, or most of the rows are others, it is another list, and nothing glides.
 */
export class Glide extends Component<{ of: RefObject<HTMLElement | null>; order: string; children: ReactNode }> {
  private rows = () => [...(this.props.of.current?.querySelectorAll<HTMLElement>("[data-glide]") ?? [])];
  getSnapshotBeforeUpdate(prev: { order: string }) {
    if (prev.order === this.props.order || prev.order.split(" ", 1)[0] !== this.props.order.split(" ", 1)[0] || motionOff()) return null;
    return new Map(this.rows().map((el) => [el.dataset.glide!, el.getBoundingClientRect()]));
  }
  componentDidUpdate(_: unknown, __: unknown, before: Map<string, DOMRect> | null) {
    if (!before?.size) return;
    const rows = this.rows();
    rows.forEach(settle);
    const now = rows.map((el) => ({ el, was: before.get(el.dataset.glide!), at: el.getBoundingClientRect() }));
    if (now.filter((r) => r.was === undefined).length > Math.max(8, rows.length / 2)) return;
    for (const { el, was, at } of now) {
      if (at.top > innerHeight || at.bottom < 0) continue;
      if (!was) {
        el.animate({ opacity: [0, 1], transform: ["translateY(-4px)", "none"] }, springs());
        continue;
      }
      const [x, y] = [was.left - at.left, was.top - at.top];
      const near = Math.min(1, FAR / Math.hypot(x, y));
      if (x || y) el.animate({ transform: [`translate(${x * near}px,${y * near}px)`, "none"] }, springs());
    }
  }
  render() {
    return this.props.children;
  }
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
    const how = springs();
    if (fresh.length === ids.length) return void box.current.animate([{ opacity: 0 }, { opacity: 1 }], how);
    for (const id of fresh) box.current.querySelector(`[data-msg="${CSS.escape(id)}"]`)?.animate([{ opacity: 0, transform: "translateY(8px)" }, { opacity: 1, transform: "none" }], how);
  }, [ids.join()]); // eslint-disable-line react-hooks/exhaustive-deps
}

/**
 * The page beside a column that comes or goes glides to its new place. A column that goes leaves its room at once; one
 * that comes fades in there (`.side`), the page not moved aside for it, so no gap opens at its other edge.
 */
export function useBeside(ref: RefObject<HTMLElement | null>, layout: string) {
  const was = useRef<number | null>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    settle(el);
    const left = el.getBoundingClientRect().left;
    if (was.current !== null && was.current > left && !motionOff()) el.animate({ transform: [`translateX(${was.current - left}px)`, "none"] }, springs());
    was.current = left;
  }, [ref, layout]);
}

/** The corner a menu grows out of: the point it was opened at, within its box at `left`, `top`. */
export const growFrom = (el: HTMLElement, left: number, top: number, x: number, y: number) =>
  `${Math.max(0, Math.min(x - left, el.offsetWidth))}px ${Math.max(0, Math.min(y - top, el.offsetHeight))}px`;

/**
 * A menu that closes, or a question answered, fades as it was, whoever closes it: it is gone from the page at once
 * (nothing waits for it), a picture of it goes in its place. `open` where it is drawn by what stays.
 */
export function useGoes(ref: RefObject<HTMLElement | null>, open: unknown = true) {
  useLayoutEffect(() => {
    const el = ref.current;
    const parent = el?.parentNode;
    if (!open || !el || !parent) return;
    return () => {
      if (motionOff() || !parent.isConnected) return;
      const picture = el.cloneNode(true) as HTMLElement;
      picture.inert = true;
      picture.setAttribute("aria-hidden", "true");
      picture.classList.add("leaving");
      parent.appendChild(picture);
      setTimeout(() => picture.remove(), LEAVE_MS);
    };
  }, [ref, open]);
}

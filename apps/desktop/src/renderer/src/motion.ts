import { useSyncExternalStore } from "react";

// The app's motion (工单 #47): what moves says something is happening, and
// nothing moves for nobody. While the window is hidden or minimized every
// animation stops — CSS ones by the class below (motion.css), those the
// Web Animations API runs (the map's comets) paused here and resumed when it
// shows again, so a resident app spends nothing on motion no one sees.

// One switch for it (Settings › General › Motion; the owner's ask, 2026-12-30): on unless the person turns it off, or
// asked their system for less motion and has not chosen here. It is on the page as <html data-motion="on|off">: the
// style sheets go by that, never by the system's setting themselves, and code by motionOff() or useMotionOff().
const KEY = "aide-motion";
const system = () => matchMedia("(prefers-reduced-motion: reduce)");
const changed = new Set<() => void>();

/** What the person chose in the app; undefined while they have not. */
export function motionChosen(): "on" | "off" | undefined {
  try {
    const v = localStorage.getItem(KEY);
    return v === "on" || v === "off" ? v : undefined;
  } catch {
    return undefined; // without storage the system's setting rules
  }
}

/** Nothing may move now. */
export const motionOff = () => document.documentElement.dataset.motion === "off";

const apply = () => {
  document.documentElement.dataset.motion = motionChosen() ?? (system().matches ? "off" : "on");
  changed.forEach((f) => f());
};

/** The person's choice, on this computer; at once in every window. */
export function setMotion(on: boolean) {
  localStorage.setItem(KEY, on ? "on" : "off");
  apply();
}

const subscribe = (f: () => void) => (changed.add(f), () => void changed.delete(f));
export const useMotionOff = () => useSyncExternalStore(subscribe, motionOff);

/** Puts it on the page, before anything is drawn, and keeps it there. */
export function followMotion() {
  apply();
  system().addEventListener("change", apply);
  addEventListener("storage", (e) => (e.key === KEY || e.key === null) && apply());
}

export function stillWhileHidden(doc: Document = document): () => void {
  const paused = new Set<Animation>();
  const apply = () => {
    const hidden = doc.hidden;
    doc.documentElement.classList.toggle("window-hidden", hidden);
    if (hidden) {
      for (const a of doc.getAnimations()) {
        if (a.playState === "running") {
          a.pause();
          paused.add(a);
        }
      }
      return;
    }
    // Only those paused here: one that ended meanwhile is not started again.
    for (const a of paused) if (a.playState === "paused") a.play();
    paused.clear();
  };
  doc.addEventListener("visibilitychange", apply);
  apply();
  return () => doc.removeEventListener("visibilitychange", apply);
}

/** How long a sheet, a menu, the search or a toast takes to go (`.leaving` in app.css), drawn as it was. */
export const LEAVE_MS = 140;

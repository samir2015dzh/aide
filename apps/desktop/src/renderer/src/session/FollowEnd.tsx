import { useEffect, useRef, useState, type CSSProperties, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { Icon } from "../icons";
import "./markdown/markdown.css";
import { AT_END, AWAY, glideStart, isMessage, unreadAfter, unreadBadge, type FollowRow } from "./followEndLogic";

// The way back to a conversation's end (工单 #241): the button, its count of messages that came in while the person
// read above, and, for the conversations that are not a session's page (an Antigravity or a Claude Code conversation,
// a DSH session, a room), following the end only while the person is at it.

/**
 * The messages that came in since the person stopped following the end. While `following`, none; the moment it stops,
 * what is there is what they saw. Earlier history coming in above does not count (unreadAfter).
 */
export function useUnread<R extends FollowRow>(rows: readonly R[], following: boolean, counted: (r: R) => boolean = isMessage): number {
  const seen = useRef<ReadonlySet<string> | null>(null);
  if (following) seen.current = null;
  else if (!seen.current) seen.current = new Set(rows.map((r) => r.key));
  return seen.current ? unreadAfter(rows, seen.current, counted) : 0;
}

/** Whether the person asked for less motion: the glide is then a jump. */
const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

/** Glides `el` to its end: from far, first straight to near it (glideStart), so a long way is not a long wait. */
export function glideToEnd(el: HTMLElement) {
  if (still()) {
    el.scrollTop = el.scrollHeight;
    return;
  }
  const from = glideStart(el.scrollTop, el.scrollHeight, el.clientHeight);
  if (from !== el.scrollTop) el.scrollTop = from;
  el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
}

/**
 * The way back down: shown (`on`) once the person is well above the end; with the count of messages that came in
 * meanwhile. `live`: a turn is being written (a dot, and its own words). `inDock`: inside the live control bar.
 */
export function ToBottomButton({ on, unread, live = false, inDock = false, onClick, style }: {
  on: boolean;
  unread: number;
  live?: boolean;
  inDock?: boolean;
  onClick: () => void;
  style?: CSSProperties;
}) {
  const { t } = useTranslation("session");
  const label = unread > 0 ? t("chat.toBottomUnread", { count: unread }) : t("chat.toBottom");
  return (
    <button
      type="button"
      className={`tobottom ${on ? "on" : ""} ${live ? "live" : ""} ${inDock ? "in-dock" : ""}`}
      style={style}
      aria-label={label}
      title={label}
      tabIndex={on ? 0 : -1}
      aria-hidden={!on}
      onClick={onClick}
      data-unread={unread}
    >
      {live && <i className="tobottom-dot" aria-hidden="true" />}
      <span>{t(live ? "chat.toBottomLive" : "chat.toBottom")}</span>
      {unread > 0 && (
        <b className="tobottom-count" aria-hidden="true">
          {t("chat.toBottomNew", { count: unread, n: unreadBadge(unread) })}
        </b>
      )}
      <Icon name="arrowDown" className="sm" />
    </button>
  );
}

export type FollowEnd = {
  /** Whether the person is at the end: the view follows it while they are. Set false before taking them elsewhere (a search hit). */
  atEnd: { current: boolean };
  /** Where the conversation goes when it grows: to its end if the person is at it (also mid-glide), else nowhere. */
  stick: () => void;
  /** Well above the end: the button shows. */
  away: boolean;
  unread: number;
  /** Back to the end, gliding; following again. */
  toEnd: () => void;
};

/**
 * Following the end of a conversation scrolled in `scroller`, whose rows are `rows`: at the end it stays there as the
 * conversation grows (the caller calls `stick` once it grew); scrolled up, it stays where the person went, the button
 * shows, and counts the messages that came in. Leaving the end is the person's doing only: rows settling their heights
 * (no wheel, touch, key or pointer of theirs) are followed back to the end.
 */
export function useFollowEnd<R extends FollowRow>(scroller: RefObject<HTMLElement | null>, rows: readonly R[], counted: (r: R) => boolean = isMessage): FollowEnd {
  const atEnd = useRef(true);
  const gliding = useRef(false);
  const touched = useRef(-Infinity);
  const [following, setFollowing] = useState(true);
  const [away, setAway] = useState(false);
  const unread = useUnread(rows, following, counted);
  const stick = () => {
    const el = scroller.current;
    if (!el || !atEnd.current) return;
    if (gliding.current) el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
    else el.scrollTop = el.scrollHeight;
  };
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const touch = () => {
      touched.current = performance.now();
      gliding.current = false;
    };
    const hold = () => {
      touched.current = Infinity;
      gliding.current = false;
      window.addEventListener("pointerup", touch, { once: true });
      window.addEventListener("pointercancel", touch, { once: true });
    };
    let last = el.scrollTop;
    const scroll = () => {
      const below = el.scrollHeight - el.scrollTop - el.clientHeight;
      if (below < AT_END) {
        atEnd.current = true;
        gliding.current = false;
      } else if (gliding.current) {
        // On the way down: still following.
      } else if (performance.now() - touched.current < 1000) {
        atEnd.current = false;
      } else if (atEnd.current && el.scrollTop < last) {
        el.scrollTop = el.scrollHeight;
      }
      last = el.scrollTop;
      setFollowing(atEnd.current);
      setAway(!atEnd.current && el.scrollHeight - el.scrollTop - el.clientHeight > AWAY);
    };
    // A glide cut short (the content grew under it) ends where it was meant to.
    const ended = () => {
      if (!gliding.current) return;
      gliding.current = false;
      if (atEnd.current) el.scrollTop = el.scrollHeight;
    };
    const keys = (e: KeyboardEvent) => {
      if (e.target === el || el.contains(e.target as Node)) touch();
    };
    el.addEventListener("scroll", scroll, { passive: true });
    el.addEventListener("scrollend", ended);
    el.addEventListener("wheel", touch, { passive: true });
    el.addEventListener("touchmove", touch, { passive: true });
    el.addEventListener("pointerdown", hold);
    window.addEventListener("keydown", keys);
    return () => {
      el.removeEventListener("scroll", scroll);
      el.removeEventListener("scrollend", ended);
      el.removeEventListener("wheel", touch);
      el.removeEventListener("touchmove", touch);
      el.removeEventListener("pointerdown", hold);
      window.removeEventListener("keydown", keys);
    };
  }, [scroller]);
  const toEnd = () => {
    const el = scroller.current;
    if (!el) return;
    atEnd.current = true;
    gliding.current = !still();
    setFollowing(true);
    setAway(false);
    glideToEnd(el);
  };
  return { atEnd, stick, away, unread, toEnd };
}

/**
 * The button for a conversation scrolled in its own box (useFollowEnd): last in that box, it stays at the bottom of
 * what is in sight however far up the person is, taking no room of its own.
 */
export function ToBottomStick({ follow }: { follow: FollowEnd }) {
  return (
    <div className="tobottom-stick">
      <ToBottomButton on={follow.away} unread={follow.unread} onClick={follow.toEnd} />
    </div>
  );
}

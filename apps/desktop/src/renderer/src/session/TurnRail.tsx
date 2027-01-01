import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { turnTimeLine, type Step } from "@aide/core";
import type { Earlier } from "./events";
import type { ConversationView } from "./Find";
import { shownWords } from "./markdown/plain";
import { railTurns, turnAt, type RailTurn } from "./rail";
import { tookText } from "./took";

/** As few turns as a rail is of use for, and how many screens long the conversation is then. */
const FEWEST = 3;
const SCREENS = 2;

type Room = { height: number; side: number };

/**
 * At the right of a long conversation, a mark for each of the person's messages (mine: their rows): the one being read
 * is darker; over one, what was asked and what came of it; a click goes there. By keyboard the menu's 跳到上一轮 and
 * 跳到下一轮 go the same way (TurnSteps). Those not read yet are one small mark at its top, which reads them. count: how many
 * turns there are; live, asks: the last one goes on, or waits for the person's answer.
 */
export function TurnRail({ items, rows, mine, isOwn, count, earlier, view, covered, live, asks }: {
  items: readonly Step[];
  rows: readonly { key: string }[];
  mine: readonly number[];
  isOwn: (it: Step) => boolean;
  count: number;
  earlier?: Earlier;
  view: ConversationView;
  covered: boolean;
  live: boolean;
  asks: boolean;
}) {
  const { t } = useTranslation("session");
  const v = useRef(view);
  v.current = view;
  const scroller = view.list?.closest<HTMLElement>(".cscroll");

  // How much room there is, and whether the conversation is long enough; no state changes while neither does.
  const [room, setRoom] = useState<Room>();
  useLayoutEffect(() => {
    if (!scroller || !view.list) return;
    const look = () => {
      const long = scroller.scrollHeight > SCREENS * scroller.clientHeight;
      const side = Math.floor(scroller.getBoundingClientRect().left + scroller.clientLeft + scroller.clientWidth - parseFloat(getComputedStyle(scroller).paddingRight) - view.list!.getBoundingClientRect().right);
      setRoom((was) => (!long ? undefined : was?.height === scroller.clientHeight && was.side === side ? was : { height: scroller.clientHeight, side }));
    };
    const sizes = new ResizeObserver(look);
    sizes.observe(scroller);
    sizes.observe(view.list);
    return () => sizes.disconnect();
  }, [scroller, view.list]);

  const on = !covered && room !== undefined && mine.length > 0 && count >= FEWEST;
  const turns = useMemo(() => (on ? railTurns(items, isOwn) : []), [on, items]); // eslint-disable-line react-hooks/exhaustive-deps

  const [now, setNow] = useState(0);
  useEffect(() => {
    if (!on || !scroller) return;
    let frame = 0;
    const look = () => {
      frame = 0;
      setNow(turnAt(mine, v.current.place()));
    };
    const soon = () => (frame ||= requestAnimationFrame(look));
    soon();
    scroller.addEventListener("scroll", soon, { passive: true });
    return () => {
      scroller.removeEventListener("scroll", soon);
      cancelAnimationFrame(frame);
    };
  }, [on, scroller, mine]);

  // More marks than there is height for: the one being read stays in sight.
  const marks = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const box = marks.current;
    const mark = box?.querySelector<HTMLElement>("[aria-current]");
    if (box && mark) box.scrollTop = mark.offsetTop - (box.clientHeight - mark.offsetHeight) / 2;
  }, [now, turns.length, room]);

  const [over, setOver] = useState<{ key: string; top: number }>();
  const shown = over && turns.find((x) => x.key === over.key);
  if (!on) return null;
  return (
    <div className="turnrail-at" onPointerLeave={() => setOver(undefined)}>
      <div className="turnrail" style={{ height: room.height - view.under, "--mark": `${Math.max(6, Math.min(22, room.side - 14))}px` } as CSSProperties}>
        <div className="turnrail-marks" ref={marks} role="navigation" aria-label={t("rail.label")} onScroll={() => setOver(undefined)}>
          {earlier && <button type="button" tabIndex={-1} className="more" title={t("rail.earlier")} aria-label={t("rail.earlier")} onPointerEnter={() => earlier.state === "idle" && earlier.load()} onClick={earlier.load} />}
          {turns.map((x, i) => (
            <button
              key={x.key}
              type="button"
              tabIndex={-1}
              className={i === turns.length - 1 && asks ? "asks" : i === turns.length - 1 && live ? "live" : undefined}
              aria-current={i === now || undefined}
              aria-label={x.text}
              style={{ "--size": x.size } as CSSProperties}
// Not as it enters: marks come under a pointer at rest as earlier turns are read.
              onPointerMove={(e) => {
                const top = e.currentTarget.getBoundingClientRect().top - e.currentTarget.closest(".turnrail-at")!.getBoundingClientRect().top;
                setOver((was) => (was?.key === x.key && was.top === top ? was : { key: x.key, top }));
              }}
              onClick={() => rows.some((r) => r.key === x.key) && view.bring(x.key, { block: "start", flash: true })}
            />
          ))}
        </div>
      </div>
      {shown && <Preview turn={shown} top={over.top} most={room.height - view.under} />}
    </div>
  );
}

/** What was asked, the first of the agent's last words, and when, how long and how much it changed. */
function Preview({ turn, top, most }: { turn: RailTurn; top: number; most: number }) {
  const { t } = useTranslation("session");
  const reply = useMemo(() => shownWords(turn.reply)[0] ?? "", [turn.reply]);
  const box = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState(top);
  useLayoutEffect(() => setAt(Math.max(8, Math.min(top - 14, most - box.current!.offsetHeight - 8))), [top, most, turn]);
  const facts = [turn.at && turnTimeLine(turn.at, undefined, new Date()), turn.took !== undefined && tookText(t, turn.took)].filter(Boolean).join(" · ");
  return (
    <div className="turnrail-tip" role="tooltip" ref={box} style={{ top: at }}>
      <b>{turn.text || t("rail.files")}</b>
      {reply && <span>{reply}</span>}
      <em>
        {facts}
        {turn.insertions > 0 && <i className="ins">+{turn.insertions}</i>}
        {turn.deletions > 0 && <i className="del">−{turn.deletions}</i>}
      </em>
    </div>
  );
}

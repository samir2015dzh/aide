import { useEffect, useRef } from "react";
import type { Earlier } from "./events";
import type { ConversationView } from "./Find";
import { useOpenChat } from "./openChat";
import { stepTarget } from "./turnStep";

/**
 * Goes from one of the person's messages (mine: their rows) to the one before or after (the menu's 跳到上一轮, 跳到下一轮),
 * reading earlier parts of the conversation while the one before is not read yet.
 */
export function TurnSteps({ rows, mine, earlier, view, covered }: { rows: readonly { key: string }[]; mine: readonly number[]; earlier?: Earlier; view: ConversationView; covered: boolean }) {
  // Up, asked for before the message it goes to was read.
  const waits = useRef(false);
  const step = (d: 1 | -1) => {
    const to = stepTarget(mine, view.place(), d);
    waits.current = to === undefined && d === -1 && earlier !== undefined && earlier.state !== "failed";
    if (to === "end") view.toEnd();
    else if (to !== undefined) view.bring(rows[to].key, { block: "start", flash: true });
    else if (waits.current && earlier?.state === "idle") earlier.load();
  };
  useEffect(() => {
    if (waits.current) step(-1);
  }, [rows, earlier?.state]); // eslint-disable-line react-hooks/exhaustive-deps
  useOpenChat("step", covered ? undefined : step);
  return null;
}

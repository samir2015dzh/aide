import { memo, useState, type ReactNode } from "react";
import { turnTimeLine } from "@aide/core";
import type { ReadRow } from "./readOnlyRows";
import { useVirtualRows, type VirtualRow, type VirtualRows } from "./useVirtualRows";

// The rows of a read-only conversation (Claude Code's, DSH's, Antigravity's own sessions): only those near what is in
// sight drawn, as a session's page does (useVirtualRows, docs/desktop-performance.md §7), the rest stood in for by
// space; drawn again only when the rows or how they draw change, not when the page around them does (工单 #291 #31).

/** Each kind's height until rows of it are measured: only how long the scrollbar is depends on it. */
const heights: Record<string, number> = { turn: 30, user: 64, agent: 160, tool: 34, turnEnd: 30, error: 40 };

function ReadRowsView<R extends VirtualRow>({ scroller, rows, row, virtual }: {
  /** The conversation's scroller, as an element (a callback ref's). */
  scroller: HTMLElement | null;
  rows: readonly R[];
  /** A row as it draws; the same function while how rows draw does not change. */
  row: (r: R) => ReactNode;
  /** Where the list's own ways go (bringing a row into view, drawing it first), for a search hit. */
  virtual?: { current: VirtualRows | null };
}) {
  const [list, setList] = useState<HTMLDivElement | null>(null);
  const v = useVirtualRows({ scroller, list, rows, initial: heights });
  if (virtual) virtual.current = v;
  return (
    <div className="rrows" ref={setList}>
      {v.parts.flatMap((part) =>
        "space" in part
          ? [<div key={`space:${part.at}`} className="vspace" style={{ height: part.space }} aria-hidden="true" />]
          : rows.slice(part.from, part.to).map((r) => (
              <div key={r.key} className="vrow rrow" data-step-key={r.key} ref={v.measure(r.key)}>
                {row(r)}
              </div>
            )),
      )}
    </div>
  );
}

export const ReadRows = memo(ReadRowsView) as typeof ReadRowsView;

/**
 * Whether a turn's row draws its time line (TimeLine draws none within half an hour of the turn before): a row that
 * draws nothing is left out, as an empty row in the list would still take a gap.
 */
export function turnShows(r: ReadRow): boolean {
  return r.it.kind !== "turn" || (!!r.it.at && turnTimeLine(r.it.at, r.previous, new Date()) !== null);
}

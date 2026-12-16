// Where the main window opens (工单 #291 #56): where it was last time, its size and whether it was maximised, when
// that place is still on a display; moved and shrunk onto the display it overlaps most when partly off it; at the
// usual size and place when its display is gone.

export type Rect = { x: number; y: number; width: number; height: number };
export type Placement = { bounds: Rect; maximized: boolean };

/** How much of the window must still be on a display for its place to be kept: enough to grab and see. */
const SEEN = { width: 120, height: 40 };

const isRect = (r: unknown): r is Rect =>
  !!r && typeof r === "object" && (["x", "y", "width", "height"] as const).every((k) => Number.isFinite((r as Record<string, unknown>)[k]));

function overlap(a: Rect, b: Rect): { width: number; height: number } {
  return {
    width: Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x),
    height: Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y),
  };
}

/**
 * The place saved (as window.json keeps it), checked against the displays' work areas now and the window's least
 * size: undefined when nothing was saved, it is malformed, or no display shows enough of it.
 */
export function placeOnDisplays(saved: unknown, areas: readonly Rect[], least: { width: number; height: number }): Placement | undefined {
  if (!saved || typeof saved !== "object") return undefined;
  const { bounds, maximized } = saved as { bounds?: unknown; maximized?: unknown };
  if (!isRect(bounds)) return undefined;
  let best: Rect | undefined;
  let most = 0;
  for (const a of areas) {
    const o = overlap(bounds, a);
    if (o.width >= SEEN.width && o.height >= SEEN.height && o.width * o.height > most) [best, most] = [a, o.width * o.height];
  }
  if (!best) return undefined;
  const width = Math.round(Math.min(Math.max(bounds.width, least.width), best.width));
  const height = Math.round(Math.min(Math.max(bounds.height, least.height), best.height));
  const x = Math.round(Math.min(Math.max(bounds.x, best.x), best.x + best.width - width));
  const y = Math.round(Math.min(Math.max(bounds.y, best.y), best.y + best.height - height));
  return { bounds: { x, y, width, height }, maximized: maximized === true };
}

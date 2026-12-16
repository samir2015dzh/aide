import { createContext, useContext, useEffect } from "react";

/**
 * How a sheet goes when it is cancelled (Escape, Cancel): at once, or, with what was typed in it unsaved,
 * after asking (工单 #291 #3). A sheet says it holds unsaved input with useSheetDirty.
 */
/** What to ask before closing: the usual "discard changes?", or a question of the sheet's own. */
export type SheetAsk = { ask: string; keep: string; drop: string };
type SheetClose = { close: () => void; setDirty: (dirty: boolean | SheetAsk) => void };
export const SheetCloseContext = createContext<SheetClose>({ close: () => {}, setDirty: () => {} });

/** Cancel the open sheet, asking first when it holds unsaved input. */
export function useCloseSheet(): () => void {
  return useContext(SheetCloseContext).close;
}

/** Tell the sheet host whether this sheet holds input that cancelling it would lose. */
export function useSheetDirty(dirty: boolean | SheetAsk | null | undefined) {
  const { setDirty } = useContext(SheetCloseContext);
  useEffect(() => {
    setDirty(dirty ?? false);
    return () => setDirty(false);
    // A question of its own counts by its words, so a new object each render does not churn.
  }, [typeof dirty === "object" && dirty ? `${dirty.ask}\n${dirty.keep}\n${dirty.drop}` : dirty, setDirty]); // eslint-disable-line react-hooks/exhaustive-deps
}


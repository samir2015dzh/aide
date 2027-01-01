import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { useLeaving } from "./components";
import { Icon } from "./icons";
import { useStore, type Toast } from "./store";
import { toastLook } from "./toast";

/**
 * A toast as it shows (工单 #291 #34): its words wrap to three lines, the whole as its title; time stops while the
 * pointer or focus is on it; its own close button, besides any undo.
 */
export function ToastCard({ toast, leaving, className = "" }: { toast: Toast; leaving: boolean; className?: string }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const look = toastLook(toast.tone);
  const [hover, setHover] = useState(false);
  const [focus, setFocus] = useState(false);
  const { holdToast } = st;
  // A new toast in its place is held too while the pointer is still on it.
  useEffect(() => {
    holdToast(hover || focus);
  }, [hover, focus, holdToast, toast.id]);
  // Over a message box or what stands in its place, never on it: it is what is written next, and its buttons are there.
  const ref = useRef<HTMLDivElement>(null);
  const [over, setOver] = useState<number>();
  useLayoutEffect(() => {
    // From the foot up, over each it would touch: a question's card stands over the message box.
    const me = ref.current!.getBoundingClientRect();
    const inWay = [...document.querySelectorAll(".content :is(.composer,.cbar:not(.leaving))")].map((el) => el.getBoundingClientRect()).filter((r) => r.height > 0 && r.top > innerHeight / 3).sort((a, b) => b.bottom - a.bottom);
    let top = me.top;
    let on: number | undefined;
    for (const r of inWay) if (r.bottom > top) top = (on = r.top) - 10 - me.height;
    if (!className) setOver(on === undefined ? undefined : innerHeight - on + 10);
  }, [toast.id, className]);
  return (
    <div
      ref={ref}
      style={{ bottom: over }}
      className={`toast ${look.cls} ${className} ${leaving ? "leaving" : ""}`}
      inert={leaving}
      role={look.role}
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      onFocus={() => setFocus(true)}
      onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setFocus(false); }}
    >
      <Icon name={look.icon} />
      <span className="toast-t" title={toast.text}>{toast.text}</span>
      {toast.undo && (
        <button className="btn sm" onClick={() => (st.set({ toast: null }), toast.undo?.())}>{t("window.undo")}</button>
      )}
      {toast.action && (
        <button className="btn sm" onClick={() => (st.set({ toast: null }), toast.action?.run())}>{toast.action.label}</button>
      )}
      <button type="button" className="toast-x" aria-label={t("window.closeToast")} onClick={() => st.set({ toast: null })}>
        <Icon name="x" />
      </button>
    </div>
  );
}

/**
 * What an action says (st.show, st.run's failures). It shows where the action was (工单 #61, the owner's rule): in
 * the sheet open over the window when there is one, under its buttons (inSheet), else at the window's foot.
 */
export function ToastView({ inSheet = false }: { inSheet?: boolean }) {
  const st = useStore();
  const { shown: toast, leaving } = useLeaving(st.toast);
  if (!toast || (st.sheet !== null) !== inSheet) return null;
  return <ToastCard toast={toast} leaving={leaving} className={inSheet ? "in-sheet" : ""} />;
}

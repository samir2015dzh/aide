import { useRef, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { useLeaving } from "./components";

// What opens in place (fold.css): a `<details class="fold">`, More's short line with 说明…, and Unfold for what a press
// brings and takes away.

/**
 * What a line leaves out, one press away: the short line, then 说明… (label), which opens the rest under it.
 * onPress: just before it opens or closes.
 */
export function More({ line, label, className = "", onPress, children }: { line?: ReactNode; label?: string; className?: string; onPress?: () => void; children: ReactNode }) {
  const { t } = useTranslation("common");
  return (
    <details className={`fold more ${className}`}>
      <summary onClick={onPress}>
        {line && <span className="more-line">{line}</span>}
        <span className="more-t">{label ?? t("explain")}</span>
      </summary>
      <div className="more-b">{children}</div>
    </details>
  );
}

/** Shows its children while `show`: they grow in where they are, and shrink away as they last were. There from the page's start, they just are (still). */
export function Unfold({ show, className = "", children }: { show: boolean; className?: string; children: ReactNode }) {
  const { shown, leaving } = useLeaving(show || null);
  const last = useRef(children);
  const still = useRef(show);
  if (!show) still.current = false;
  if (show) last.current = children;
  if (!shown) return null;
  return (
    <div className={`unfold ${still.current ? "still" : ""} ${leaving ? "leaving" : ""} ${className}`} inert={leaving}>
      {last.current}
    </div>
  );
}

import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";

/**
 * A button for something that can't be taken back that asks once, in its place (工单 #291 #13): pressed, it
 * turns into "ask [Cancel] [confirm]". Escape cancels the question only: the sheet or page around it stays.
 */
export function ConfirmInline({
  label,
  ask,
  confirm,
  run,
  className = "btn",
  disabled,
  title,
  testId,
}: {
  label: ReactNode;
  ask: string;
  confirm: string;
  run: () => unknown;
  className?: string;
  disabled?: boolean;
  title?: string;
  testId?: string;
}) {
  const [asking, setAsking] = useState(false);
  const first = useRef<HTMLButtonElement>(null);
  const back = useRef(false);
  // Cancelled, focus goes back to the button that asked.
  useEffect(() => {
    if (!asking && back.current) (first.current?.focus(), (back.current = false));
  }, [asking]);
  if (!asking)
    return (
      <button ref={first} type="button" className={className} disabled={disabled} title={title} data-testid={testId} onClick={() => setAsking(true)}>
        {label}
      </button>
    );
  return <ConfirmAsk ask={ask} confirm={confirm} testId={testId} cancel={() => ((back.current = true), setAsking(false))} run={() => (setAsking(false), void run())} />;
}

/** The question itself, for an action asked for elsewhere (a menu): "ask [Cancel] [confirm]"; Escape cancels it. */
export function ConfirmAsk({ ask, confirm, run, cancel, testId }: { ask: string; confirm: string; run: () => unknown; cancel: () => void; testId?: string }) {
  const { t } = useTranslation("common");
  const key = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    // The sheet host skips an Escape already taken.
    e.preventDefault();
    e.stopPropagation();
    cancel();
  };
  return (
    <span className="confirm-inline" role="group" aria-label={ask} onKeyDown={key} style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
      <span className="confirm-inline-ask" style={{ fontSize: 13, color: "var(--color-text)" }}>
        {ask}
      </span>
      <button type="button" className="btn sm" autoFocus onClick={cancel}>
        {t("confirmInline.cancel")}
      </button>
      <button type="button" className="btn sm danger" data-testid={testId ? `${testId}-confirm` : undefined} onClick={() => void run()}>
        {confirm}
      </button>
    </span>
  );
}

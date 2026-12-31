import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { useFocusTrap, useLeaving } from "../components";
import { Thumb } from "../glide";
import { Icon } from "../icons";
import type { PickerOption } from "../Picker";

// What a message goes with (its model, effort, permission…) behind one pill in the message box (the owner's ruling,
// 2026-12-30: four chips side by side were too much): the pill shows them in a word each, a click opens them all in
// one panel over it, which stays while several are changed.

export type Param = {
  id: string;
  /** "模型", "推理强度", "权限"… */
  label: string;
  value: string;
  options: PickerOption<string>[];
  onChange: (v: string) => void;
  /** What the pill shows of it: a short word, an icon, or both. */
  mark?: ReactNode;
  icon?: ReactNode;
  /** A few short choices side by side, not a list. */
  row?: boolean;
  /** The choice in full, when it is not one of the options (what the session runs with, only told). */
  said?: string;
  caution?: boolean;
};

export function ParamPill({ params, disabled = false, onOpen }: { params: Param[]; disabled?: boolean; /** As the panel opens: lists that may be stale ask again. */ onOpen?: () => void }) {
  const { t } = useTranslation("common");
  const [open, setOpen] = useState(false);
  const anim = useLeaving(open ? true : null);
  const btn = useRef<HTMLButtonElement>(null);
  const id = useId();
  if (params.length === 0) return null;
  const full = params.map((p) => t("composer.paramIs", { what: p.label, value: chosenText(p) }));
  const words = params.filter((p) => p.mark);
  return (
    <>
      <button
        type="button"
        ref={btn}
        className={`ppill ${open ? "on" : ""} ${params.some((p) => p.caution) ? "is-caution" : ""}`}
        aria-label={t("composer.params")}
        aria-describedby={id}
        aria-haspopup="dialog"
        aria-expanded={open}
        disabled={disabled}
        title={full.join("\n")}
        onClick={() => (open || onOpen?.(), setOpen(!open))}
      >
        {params[0].icon}
        <span className="ppill-w" aria-hidden="true">
          {words.map((p, i) => (
            <span key={p.id}>
              {i > 0 && <i> · </i>}
              <b key={String(chosenText(p))}>{p.mark}</b>
            </span>
          ))}
        </span>
        {params.slice(1).map((p) => p.icon && <span key={p.id} className={`ppill-i ${p.caution ? "is-caution" : ""}`}>{p.icon}</span>)}
        <span className="sr-only" id={id}>{full.join("，")}</span>
      </button>
      {anim.shown && createPortal(<Panel params={params} at={btn.current!} leaving={anim.leaving} onClose={() => setOpen(false)} />, document.body)}
    </>
  );
}

const chosenText = (p: Param) => p.said ?? p.options.find((o) => o && o.value === p.value)?.label ?? p.value;

function Panel({ params, at, leaving, onClose }: { params: Param[]; at: HTMLElement; leaving: boolean; onClose: () => void }) {
  const { t } = useTranslation("common");
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top?: number; bottom?: number; maxHeight: number; transformOrigin?: string }>({ left: -9999, top: 0, maxHeight: 0 });
  useFocusTrap(ref, !leaving);
  useLayoutEffect(() => {
    const place = () => {
      const r = at.getBoundingClientRect();
      const left = Math.max(8, Math.min(r.left, innerWidth - 8 - ref.current!.offsetWidth));
      // Held by the edge at the pill: with more or fewer choices it grows away from it.
      const x = `${(r.left + r.right) / 2 - left}px`;
      setPos(
        r.top > innerHeight / 2
          ? { left, bottom: innerHeight - r.top + 6, maxHeight: r.top - 14, transformOrigin: `${x} 100%` }
          : { left, top: r.bottom + 6, maxHeight: innerHeight - r.bottom - 14, transformOrigin: `${x} 0` },
      );
    };
    place();
    addEventListener("resize", place);
    return () => removeEventListener("resize", place);
  }, [at]);
  useEffect(() => {
    if (leaving) return;
    const outside = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && !at.contains(e.target as Node) && onClose();
    document.addEventListener("mousedown", outside);
    addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      removeEventListener("blur", onClose);
    };
  }, [at, leaving]); // eslint-disable-line react-hooks/exhaustive-deps
  const onKeyDown = (e: ReactKeyboardEvent) => {
    if (e.key !== "Escape") return;
    e.preventDefault();
    e.stopPropagation();
    onClose();
    at.focus();
  };
  return (
    <div className={`vmenu pparams ${leaving ? "leaving" : ""}`} inert={leaving} role="dialog" aria-label={t("composer.params")} tabIndex={-1} ref={ref} style={pos} onKeyDown={onKeyDown}>
      {params.map((p) => <Section key={p.id} p={p} />)}
    </div>
  );
}

/** One thing to choose: its name, then its choices. The arrows only move: Return or Space picks, as each pick may be sent at once. */
function Section({ p }: { p: Param }) {
  const box = useRef<HTMLDivElement>(null);
  const id = useId();
  const options = p.options.filter((o) => o !== null);
  const stop = options.find((o) => o.value === p.value && !o.disabled) ?? options.find((o) => !o.disabled);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    const all = [...box.current!.querySelectorAll<HTMLElement>("[role=radio]:not(:disabled)")];
    const i = all.indexOf(document.activeElement as HTMLElement);
    const go = { ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
    if (go === undefined || all.length === 0) return;
    e.preventDefault();
    all[(go + all.length) % all.length].focus();
  };
  return (
    <section className="pparam">
      <h4 aria-hidden="true">{p.label}</h4>
      <div ref={box} className={p.row ? "seg" : "pparam-list"} role="radiogroup" aria-label={p.label} onKeyDown={onKeyDown}>
        {p.said !== undefined && <p className="pparam-said">{p.said}</p>}
        {options.map((o) => {
          const on = o.value === p.value;
          const pick = { type: "button" as const, role: "radio", "aria-checked": on, tabIndex: o === stop ? 0 : -1, disabled: o.disabled, onClick: () => !on && p.onChange(o.value) };
          if (p.row) return <button key={o.value} {...pick} className={on ? "on" : ""}>{on && <Thumb group={id} className="seg-thumb" />}{o.label}</button>;
          return (
            <button key={o.value} {...pick} className="mi">
              <span className="ck">{on && <Icon name="check" className="sm" />}</span>
              {o.icon}
              <span className="picker-l">
                {o.label}
                {o.sub && <small>{o.sub}</small>}
              </span>
            </button>
          );
        })}
      </div>
    </section>
  );
}

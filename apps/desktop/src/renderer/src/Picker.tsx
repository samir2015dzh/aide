import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { i18n } from "../../shared/i18n";
import { menuKeys, useLeaving } from "./components";
import { Icon } from "./icons";

// The app's own pop-up button (工单 #68): the label of what is chosen with ⌃⌄ beside it, and on a click a menu of the
// choices, the chosen one ticked, as macOS draws one — never the browser's own <select>. The keyboard works as in a
// native menu: arrows move, Return or Space picks, Esc closes back to the button.

export type PickerOption<T extends string | number> = { value: T; label: string; sub?: string; icon?: ReactNode; disabled?: boolean } | null;

export function Picker<T extends string | number>({
  value, options, onChange, label, disabled = false, size = "", className = "", chip = false, placeholder = "", showLabel = false, onOpen, leadIcon, footer, mark, dot = false, id,
}: {
  /** The button's id, for a <label htmlFor> beside it (工单 #291 #51). */
  id?: string;
  value: T;
  /** null: a separator. */
  options: PickerOption<T>[];
  onChange: (v: T) => void;
  /** What it picks, for screen readers (it shows the choice, not this). */
  label: string;
  disabled?: boolean;
  size?: "" | "sm";
  className?: string;
  /** Drawn as a quiet chip (in a composer), not as a button. */
  chip?: boolean;
  placeholder?: string;
  /** Says what it picks before the choice ("推理强度 · 高"), where a bare value would not say (工单 #140 P11). */
  showLabel?: boolean;
  /** As its menu opens: a list that may be stale asks again (工单 #129 返修: model lists). */
  onOpen?: () => void;
  /** Quiet leading glyph when the chosen option carries no icon of its own. */
  leadIcon?: ReactNode;
  /** Optional inline footer control group rendered below the menu options (e.g. reasoning effort slider inside Model menu). */
  footer?: ReactNode;
  /**
   * Given, the chip shows its icon and this short mark only ("" none), as the phone's composer does (工单 #203 B): the
   * choice in full stays in its menu, its tooltip, and (hidden) in the button, so a long model name never wraps the row.
   */
  mark?: ReactNode;
  /** With mark: a dot on the icon, as the phone's shield once another than the default is chosen. */
  dot?: boolean;
}) {
  const [open, setOpen] = useState<false | "mouse" | "key">(false);
  const menuAnim = useLeaving(open ? open : null);
  const btn = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState({ left: -9999, top: 0, minWidth: 0 });
  const chosen = options.find((o) => o && o.value === value);
  // Its name stays what it picks; what is chosen is read after it, as its description (工单 #291 #51).
  const valueId = useId();
  useLayoutEffect(() => {
    if (!open || !btn.current || !menu.current) return;
    const r = btn.current.getBoundingClientRect();
    const h = menu.current.offsetHeight;
    const w = Math.max(menu.current.offsetWidth, r.width);
    const below = r.bottom + 4 + h <= innerHeight - 8;
    setAt({ left: Math.max(8, Math.min(r.left, innerWidth - 8 - w)), top: below ? r.bottom + 4 : Math.max(8, r.top - 4 - h), minWidth: r.width });
    const items = [...menu.current.querySelectorAll<HTMLElement>("[role=menuitemradio]:not(:disabled)")];
    (open === "key" ? (items.find((x) => x.getAttribute("aria-checked") === "true") ?? items[0]) : menu.current)?.focus();
  }, [open]);
  useEffect(() => {
    if (!open) return;
    const outside = (e: MouseEvent) => !menu.current?.contains(e.target as Node) && !btn.current?.contains(e.target as Node) && setOpen(false);
    const blur = () => setOpen(false);
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", blur);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", blur);
    };
  }, [open]);
  const pick = (v: T) => {
    setOpen(false);
    btn.current?.focus();
    if (v !== value) onChange(v);
  };
  const onKeyDown = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    menuKeys(e, menu.current, () => setOpen(false), btn.current); // 工单 #291 #47
  };
  const hasIcon = Boolean(chosen?.icon || leadIcon);
  return (
    <>
      <button
        type="button"
        ref={btn}
        className={`picker ${chip ? "chip" : ""} ${mark !== undefined ? "compact" : ""} ${hasIcon ? "has-ic" : ""} ${size} ${open ? "on" : ""} ${className}`}
        id={id}
        aria-label={label}
        aria-describedby={valueId}
        aria-haspopup="menu"
        aria-expanded={!!open}
        disabled={disabled}
        title={mark !== undefined && chosen ? `${label} · ${chosen.label}` : chosen?.label}
        onClick={(e) => (open ? setOpen(false) : (onOpen?.(), setOpen(e.detail ? "mouse" : "key")))}
        onKeyDown={(e) => (e.key === "ArrowDown" || e.key === "ArrowUp") && !open && (e.preventDefault(), onOpen?.(), setOpen("key"))}
      >
        {mark !== undefined ? (
          <>
            <span className={`picker-ic ${dot ? "dot" : ""}`}>{chosen?.icon ?? leadIcon}</span>
            {mark !== "" && <span className="picker-m" aria-hidden="true">{mark}</span>}
            <span className="picker-v" id={valueId}>{chosen?.label ?? placeholder}</span>
          </>
        ) : (
          <>
            {chosen?.icon ?? leadIcon}
            {showLabel && <span className="picker-k">{label}</span>}
            <span className="picker-v" id={valueId}>{chosen?.label ?? placeholder}</span>
            {/* 下拉一律单箭头，不用 macOS 的上下双箭头（工单 #291 #64） */}
            <Icon name="chevD" className="sm picker-c" />
          </>
        )}
      </button>
      {menuAnim.shown &&
        createPortal(
          <div className={`vmenu picker-menu ${menuAnim.leaving ? "leaving" : ""}`} inert={menuAnim.leaving} role="menu" aria-label={label} tabIndex={-1} ref={menu} style={at} onKeyDown={onKeyDown}>
            {options.map((o, i) =>
              o ? (
                <button
                  key={String(o.value)}
                  type="button"
                  className="mi"
                  role="menuitemradio"
                  aria-checked={o.value === value}
                  tabIndex={-1}
                  disabled={o.disabled}
                  onMouseMove={(e) => e.currentTarget.focus()}
                  onClick={() => pick(o.value)}
                >
                  <span className="ck">{o.value === value && <Icon name="check" className="sm" />}</span>
                  {o.icon}
                  <span className="picker-l">
                    {o.label}
                    {o.sub && <small>{o.sub}</small>}
                  </span>
                </button>
              ) : (
                <div key={`sep${i}`} className="msep" role="separator" />
              ),
            )}
            {footer && (
              <>
                <div className="msep" role="separator" />
                <div className="picker-foot">{footer}</div>
              </>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}

/** A tick box the app's own way (工单 #68): a round check, as in Apple's lists, never the browser's checkbox. */
export function Check({ on, label, set, disabled, id }: { on: boolean; label: string; set: (on: boolean) => void; disabled?: boolean; id?: string }) {
  return (
    <button type="button" id={id} className={`chk ${on ? "on" : ""}`} role="checkbox" aria-checked={on} aria-label={label} disabled={disabled} onClick={() => set(!on)}>
      {on && <Icon name="check" className="sm" />}
    </button>
  );
}

export type SegOption<T extends string | number> = {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  /** A count, drawn as a gray badge inside the segment (never "(12)" in the words). */
  count?: number;
  /** Something quiet after the label (e.g. why the option can't be picked). */
  tag?: ReactNode;
  title?: string;
  disabled?: boolean;
};

/**
 * The app's one segmented control (C 桌面分段): a pill track, the chosen one a raised white thumb in dark semibold
 * words, for "switch view / pick one of a few". Read out as a radio group; the arrow keys (and Home / End) move the
 * choice, as in a native one, and only the chosen segment takes Tab. Filter chips and option cards are not this.
 */
export function Segmented<T extends string | number>({
  value, options, onChange, label, className = "",
}: {
  value: T;
  options: SegOption<T>[];
  onChange: (v: T) => void;
  /** What it picks, for screen readers. */
  label?: string;
  className?: string;
}) {
  const box = useRef<HTMLDivElement>(null);
  const open = options.filter((o) => !o.disabled);
  const stop = open.some((o) => o.value === value) ? value : open[0]?.value;
  const onKeyDown = (e: ReactKeyboardEvent) => {
    const i = open.findIndex((o) => o.value === stop);
    const go = { ArrowRight: i + 1, ArrowDown: i + 1, ArrowLeft: i - 1, ArrowUp: i - 1, Home: 0, End: open.length - 1 }[e.key];
    if (go === undefined || open.length === 0) return;
    e.preventDefault();
    e.stopPropagation();
    const next = open[(go + open.length) % open.length];
    box.current?.querySelectorAll<HTMLElement>("[role=radio]")[options.indexOf(next)]?.focus();
    if (next.value !== value) onChange(next.value);
  };
  return (
    <div ref={box} className={`seg ${className}`} role="radiogroup" aria-label={label} onKeyDown={onKeyDown}>
      {options.map((o) => {
        const on = o.value === value;
        return (
          <button
            type="button"
            key={String(o.value)}
            role="radio"
            aria-checked={on}
            tabIndex={o.value === stop ? 0 : -1}
            className={on ? "on" : ""}
            disabled={o.disabled}
            title={o.title}
            onClick={() => !on && onChange(o.value)}
          >
            {o.icon}
            {o.label}
            {o.count !== undefined && <span className="seg-n">{o.count}</span>}
            {o.tag}
          </button>
        );
      })}
    </div>
  );
}

export type ChoiceOption<T extends string | number> = Exclude<PickerOption<T>, null> & { title?: string };

/** Segmented control when <= maxSeg items fit comfortably, automatically switching to Picker when more machines/agents exist. */
export function Choice<T extends string | number>({
  value, options, onChange, label, className = "psel", maxSeg = 3,
}: {
  value: T;
  options: ChoiceOption<T>[];
  onChange: (v: T) => void;
  label: string;
  className?: string;
  maxSeg?: number;
}) {
  if (options.length > maxSeg) return <Picker className={className} label={label} value={value} onChange={onChange} options={options} />;
  return (
    <Segmented
      label={label}
      value={value}
      onChange={onChange}
      options={options.map((o) => ({ value: o.value, icon: o.icon, label: o.sub ? <>{o.label} · {o.sub}</> : o.label, disabled: o.disabled, title: o.title }))}
    />
  );
}

/**
 * A whole number the app's own way (C 桌面勾选: never the browser's number box): a field with − and + beside it. The
 * keyboard works as a native spin button: ↑ / ↓ step by one, PageUp / PageDown by ten, Home / End to the ends; typed
 * digits are kept, clamped into range when it loses focus.
 */
export function Stepper({ id, value, onChange, min, max, label, width = 64 }: {
  id?: string;
  value: string;
  onChange: (v: string) => void;
  min: number;
  max: number;
  label?: string;
  width?: number;
}) {
  const n = Number.parseInt(value, 10);
  const ok = Number.isFinite(n);
  const set = (x: number) => onChange(String(Math.min(max, Math.max(min, x))));
  const step = (d: number) => set((ok ? n : min) + d);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    const d = ({ ArrowUp: 1, ArrowDown: -1, PageUp: 10, PageDown: -10 } as Record<string, number>)[e.key];
    if (d !== undefined) step(d);
    else if (e.key === "Home") set(min);
    else if (e.key === "End") set(max);
    else return;
    e.preventDefault();
  };
  return (
    <span className="stepper">
      <input
        id={id}
        className="field mono"
        style={{ width }}
        role="spinbutton"
        inputMode="numeric"
        aria-label={label}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={ok ? n : undefined}
        value={value}
        onChange={(e) => onChange(e.target.value.replace(/\D/g, "").slice(0, String(max).length))}
        onKeyDown={onKeyDown}
        onBlur={() => ok && set(n)}
      />
      {/* The field itself takes the keys; these are for the pointer only. */}
      <button type="button" className="tb sm" tabIndex={-1} aria-hidden="true" disabled={ok && n <= min} onClick={() => step(-1)}>
        <Icon name="minus" className="sm" />
      </button>
      <button type="button" className="tb sm" tabIndex={-1} aria-hidden="true" disabled={ok && n >= max} onClick={() => step(1)}>
        <Icon name="plus" className="sm" />
      </button>
    </span>
  );
}

const pad2 = (n: number) => String(n).padStart(2, "0");
/** Where each part of a clock field's text is: [start, end) of hours and minutes, and before them a date's. */
const clockParts = { time: [[0, 2], [3, 5]], datetime: [[0, 4], [5, 7], [8, 10], [11, 13], [14, 16]] } as const;

/** Whether a clock field's value is whole: "HH:MM", or "YYYY-MM-DDTHH:MM" a real local date and time. */
export function clockValid(kind: "time" | "datetime", v: string): boolean {
  if (kind === "time") {
    const m = /^(\d{1,2}):(\d{2})$/.exec(v);
    return !!m && Number(m[1]) <= 23 && Number(m[2]) <= 59;
  }
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})$/.exec(v);
  if (!m) return false;
  const d = new Date(v);
  return !Number.isNaN(d.getTime()) && d.getDate() === Number(m[3]) && d.getHours() === Number(m[4]) && d.getMinutes() === Number(m[5]);
}

/**
 * A time ("HH:MM") or a local date and time ("YYYY-MM-DDTHH:MM", shown with a space) the app's own way: a field like
 * the app's other fields, never the browser's time picker. It takes typing, and ↑ / ↓ step the part under the caret
 * (hour, minute, and a date's year, month and day), a date rolling over as a calendar does.
 */
export function ClockField({ id, kind, value, onChange, label, width }: {
  id?: string;
  kind: "time" | "datetime";
  value: string;
  onChange: (v: string) => void;
  label?: string;
  width?: number;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const keep = useRef<[number, number] | null>(null);
  useLayoutEffect(() => {
    if (keep.current && ref.current) ref.current.setSelectionRange(...keep.current);
    keep.current = null;
  }, [value]);
  const shown = kind === "datetime" ? value.replace("T", " ") : value;
  const onKeyDown = (e: ReactKeyboardEvent<HTMLInputElement>) => {
    const d = { ArrowUp: 1, ArrowDown: -1 }[e.key as "ArrowUp" | "ArrowDown"];
    if (d === undefined) return;
    e.preventDefault();
    const at = e.currentTarget.selectionStart ?? 0;
    const parts = clockParts[kind];
    const i = Math.max(0, parts.findIndex(([, end]) => at <= end));
    let next: string;
    if (kind === "time") {
      const [h, m] = clockValid("time", value) ? value.split(":").map(Number) : [0, 0];
      next = i === 0 ? `${pad2((h + d + 24) % 24)}:${pad2(m)}` : `${pad2(h)}:${pad2((m + d + 60) % 60)}`;
    } else {
      const t = clockValid("datetime", value) ? new Date(value) : new Date();
      if (i === 0) t.setFullYear(t.getFullYear() + d);
      else if (i === 1) t.setMonth(t.getMonth() + d);
      else if (i === 2) t.setDate(t.getDate() + d);
      else if (i === 3) t.setHours(t.getHours() + d);
      else t.setMinutes(t.getMinutes() + d);
      next = `${t.getFullYear()}-${pad2(t.getMonth() + 1)}-${pad2(t.getDate())}T${pad2(t.getHours())}:${pad2(t.getMinutes())}`;
    }
    keep.current = [parts[i][0], parts[i][1]];
    onChange(next);
  };
  return (
    <input
      ref={ref}
      id={id}
      className="field mono"
      inputMode="numeric"
      aria-label={label}
      aria-invalid={value !== "" && !clockValid(kind, value)}
      placeholder={i18n.t(kind === "time" ? "common:clock.timeHint" : "common:clock.dateTimeHint")} /* 走文案（工单 #291 #66） */
      style={width ? { width } : undefined}
      value={shown}
      onChange={(e) => {
        const typed = e.target.value.replace(/[^\d:\- ]/g, "");
        onChange(kind === "datetime" ? typed.replace(" ", "T") : typed);
      }}
      onKeyDown={onKeyDown}
    />
  );
}

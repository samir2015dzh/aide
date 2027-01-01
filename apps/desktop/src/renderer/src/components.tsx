import { SessionStatus, type Session } from "@aide/proto/session";
import { codingAgentShort, codingAgentTitle, isActive, isFailed, livenessOf, sessionStateOf, stateLine, statusTitle, type StateView } from "@aide/core";
import { useNow, useStore } from "./store";
import { AgentLogo, AgentTile, kindNamed, type GrantLook, type PersonalAgentKind } from "@aide/ui";
import { botLook, grantLook, type BotLook, type BotMood } from "@aide/core/avatar";
import { BotAvatarEditor, GrokBotMark } from "@aide/ui/grok";
import { Component, useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type InputHTMLAttributes, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { growFrom, useGoes } from "./glide";
import { Icon } from "./icons";
import { LEAVE_MS } from "./motion";

export { LEAVE_MS };

/**
 * `value` while it is there, and its last value for LEAVE_MS more once it goes (`leaving`),
 * for what shows it to fade out instead of vanishing. A new value shows at once.
 */
export function useLeaving<T>(value: T | null | undefined): { shown: T | null; leaving: boolean } {
  const [last, setLast] = useState<T | null>(value ?? null);
  if (value != null && value !== last) setLast(value);
  const leaving = value == null && last !== null;
  useEffect(() => {
    if (!leaving) return;
    const id = setTimeout(() => setLast(null), LEAVE_MS);
    return () => clearTimeout(id);
  }, [leaving]);
  return { shown: value ?? last, leaving };
}

/** Something in a row that comes and goes: it opens its place and fades in, and closes it again, so its neighbours glide instead of jumping. */
export function Slot({ children }: { children: ReactNode }) {
  const { shown, leaving } = useLeaving(children || null);
  if (!shown) return null;
  return (
    <span className={`slot ${leaving ? "gone" : ""}`} inert={leaving}>
      <span>{shown}</span>
    </span>
  );
}

/**
 * What a session is doing and how fresh that is (docs/session-states.md), from what is last known of it and its
 * machine, at a clock that ticks each second.
 */
export function useStateView(s: Session, interval = 1000): StateView {
  const st = useStore();
  const now = useNow(interval);
  const raw = st.lastKnown(s.sessionId) ?? s;
  return sessionStateOf(raw, livenessOf(st.machines.find((m) => m.machineId === s.machineId)), st.stateLimits, now);
}

/** A session's state in a line, both parts: "Running · quiet 12 min", "Lost · last known Running · 7 min ago". */
export function StateText({ s }: { s: Session }) {
  return <>{stateLine(useStateView(s))}</>;
}

/** The session's state as a small dot: orange waits on you, red failed, blue runs, green completed, hollow archived, grey unknown. */
export function StatusDot({ s }: { s: Session }) {
  const { t } = useTranslation("common");
  const c =
    s.status === SessionStatus.WAITING_INPUT ? "w"
    : isFailed(s) ? "c"
    : s.status === SessionStatus.RUNNING ? "r"
    : isActive(s) ? "p"
    : s.status === SessionStatus.IDLE ? "d"
    : s.status === SessionStatus.ARCHIVED ? "a"
    : "i";
  return <span className={`sdot ${c}`} role="img" aria-label={isFailed(s) && s.status !== SessionStatus.CRASHED ? t("status.failed") : statusTitle(s.status)} />;
}

/**
 * A face (工单 #83): the Grok Bot character ported from BotArk (@aide/ui/grok) in its look, in the state given, and its
 * app's logo on its corner when given (the character is the face; the logo says which app it is).
 * It looks where the pointer goes over the row it is in, and a click there pokes it; follow: it follows the pointer
 * anywhere (a bot's own page). Small ones (a list's) draw fewer frames, fewer still while the page scrolls; still
 * rests it (where many show and nothing works for them).
 */
export function Face({ seed, look, mood, size, app, still = false, follow = false }: { seed: string; look: BotLook; mood?: BotMood; size: number; app?: string; still?: boolean; follow?: boolean }) {
  const ref = useRef<HTMLSpanElement>(null);
  const [gaze, setGaze] = useState<[number, number] | null>(null);
  const [poke, setPoke] = useState(0);
  useEffect(() => {
    const mark = ref.current;
    const row = mark?.closest<HTMLElement>("button, a, [role=listitem]");
    if (!mark || !row) return;
    // Grok Bot's attachMarkHoverGaze, as BotArk's BotListItem: the pointer's way from the mark, up positive.
    const move = (e: PointerEvent) => {
      const r = mark.getBoundingClientRect();
      const span = Math.max(r.width, 1) * 0.5;
      const k = (v: number) => Math.max(-1, Math.min(1, v / span));
      setGaze([k(e.clientX - (r.left + r.width / 2)), k(-(e.clientY - (r.top + r.height / 2)))]);
    };
    const leave = () => setGaze(null);
    const click = () => setPoke((n) => n + 1);
    if (!follow) row.addEventListener("pointermove", move);
    if (!follow) row.addEventListener("pointerleave", leave);
    row.addEventListener("click", click);
    return () => (row.removeEventListener("pointermove", move), row.removeEventListener("pointerleave", leave), row.removeEventListener("click", click));
  }, [follow]);
  return (
    <span ref={ref} className="bav-mark" style={{ width: size, height: size }}>
      <GrokBotMark
        seed={seed}
        shape={look.shape}
        color={look.color}
        grokState={mood?.state}
        status={mood?.status}
        isPaused={still}
        gaze={gaze}
        followPointer={follow}
        pokeSignal={poke}
        sizePx={size}
        maxFrameRate={size < 40 ? 30 : 60}
      />
      {app && (
        <span className="bav-app" aria-hidden="true">
          <AgentLogo agent={app} size={Math.max(8, Math.round(size * 0.26))} />
        </span>
      )}
    </span>
  );
}

/** A grant's app, for the logo on its face: the one its owner picked before (an "app:" icon), else its name's. */
export function grantApp(c: GrantLook): string | undefined {
  return c.icon?.startsWith("app:") ? c.icon.slice(4) : kindNamed(c.label)?.logo;
}

/** A grant's seed and look: its icon's, else its seed's (its client id; a grant known only by name, its name). */
export function grantFace(c: GrantLook): { seed: string; look: BotLook } {
  const seed = c.clientId ? `c:${c.clientId}` : c.label;
  return { seed, look: grantLook(c.icon, seed) ?? botLook({ key: seed, personas: [] }) };
}

/**
 * The one avatar editor (工单 #83: making a contact, changing a bot's look, adding a contact): BotArk's, ported — the
 * character live and large (it follows the pointer, a pick pokes it), the 26 shapes resting, the 11 colours.
 */
export function LookEditor({ seed, look, onChange }: { seed: string; look: BotLook; onChange: (l: BotLook) => void }) {
  const { t } = useTranslation("common");
  return (
    <BotAvatarEditor
      seed={seed}
      shape={look.shape}
      color={look.color}
      onChange={onChange}
      words={{ shapes: t("avatar.shapes"), colors: t("avatar.colors"), poke: t("avatar.poke"), shape: (s) => t(`avatar.shape.${s}`), color: (c) => t(`avatar.color.${c}`) }}
    />
  );
}

export function GrantAvatar({ c, size = "" }: { c: GrantLook; size?: "" | "md" | "lg" | "xl" | "sm" }) {
  return <GrantFaceAt c={c} size={{ sm: 16, md: 28, lg: 40, xl: 52, "": 22 }[size]} />;
}

/**
 * A grant's face at any size (工单 #83): its character, the same as its bot's on the roster, and its app's logo where
 * it can be read (a grant is a connection: which app it is matters there).
 */
export function GrantFaceAt({ c, size }: { c: GrantLook; size: number }) {
  const f = grantFace(c);
  return <Face seed={f.seed} look={f.look} size={size} app={size >= 22 ? grantApp(c) : undefined} />;
}

/** A personal agent kind's icon: its app's, or for Other Agent a plain tile. */
export function PersonalAgentIcon({ kind, size }: { kind: PersonalAgentKind; size: number }) {
  if (kind.logo) return <AgentTile agent={kind.logo} size={size} />;
  return (
    <span className="pa-icon other" style={{ width: size, height: size }} aria-hidden="true">
      <i>
        <Icon name="terminal" />
      </i>
    </span>
  );
}

/** A coding agent: its logo and (short or full) name. */
export function AgentName({ agent, full }: { agent: string; full?: boolean }) {
  return (
    <span className="agc">
      <AgentLogo agent={agent} size={15} />
      {full ? codingAgentTitle(agent) : codingAgentShort(agent)}
    </span>
  );
}

export type MenuEntry = {
  id: string;
  label: string;
  run: () => void;
  /** An icon before the label. */
  icon?: string;
  /** A destructive item (删除、移除): red, apart after a separator when `sep`. */
  danger?: boolean;
  disabled?: boolean;
  /** A separator before it. */
  sep?: boolean;
};

/** What Tab stops on: what can take the focus and is shown. */
const TABBABLE = 'a[href], button:not(:disabled), input:not(:disabled):not([type=hidden]), select:not(:disabled), textarea:not(:disabled), [tabindex]:not([tabindex="-1"]), [contenteditable=true]';

function tabbables(box: HTMLElement): HTMLElement[] {
  return [...box.querySelectorAll<HTMLElement>(TABBABLE)].filter((el) => !el.closest("[inert]") && el.getClientRects().length > 0);
}

/**
 * Keeps the keyboard in what opens over the page (工单 #291 #48): opened, the focus goes in (to what it gave the focus
 * itself, else its first field or button, else itself); Tab and Shift-Tab go round inside it; closed, the focus goes
 * back to what had it before, when that is still there and nothing else took it. `again` changing (a sheet giving way
 * to another) moves the focus in once more.
 */
export function useFocusTrap(ref: RefObject<HTMLElement | null>, open: boolean, again?: unknown) {
  // What had the focus as it opened, read while drawing: by its effects, an autoFocus inside has taken it.
  const back = useRef<HTMLElement | null>(null);
  const was = useRef(false);
  if (open !== was.current) {
    was.current = open;
    if (open) back.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  }
  useEffect(() => {
    const box = ref.current;
    if (!open || !box || box.contains(document.activeElement)) return;
    (tabbables(box)[0] ?? box).focus();
  }, [open, again, ref]);
  useEffect(() => {
    if (!open) return;
    const key = (e: KeyboardEvent) => {
      const box = ref.current;
      if (e.key !== "Tab" || e.defaultPrevented || !box) return;
      const all = tabbables(box);
      const at = document.activeElement;
      const i = all.indexOf(at as HTMLElement);
      // Its own menus, drawn over the window outside it, keep their keys.
      if (i < 0 && at && at !== document.body && !box.contains(at) && at.closest("[role=menu], [role=listbox]")) return;
      if (all.length === 0) {
        e.preventDefault();
        box.focus();
      } else if (e.shiftKey ? i <= 0 : i < 0 || i === all.length - 1) {
        e.preventDefault();
        all[e.shiftKey ? all.length - 1 : 0].focus();
      }
    };
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("keydown", key);
      const box = ref.current;
      const now = document.activeElement;
      if (back.current?.isConnected && (!now || now === document.body || box?.contains(now))) back.current.focus();
    };
  }, [open, ref]);
}

/**
 * The keys every menu of the app shares, as a native menu (工单 #291 #47): ↓ ↑ move round its items that can be
 * chosen, Home and End go to the ends, Esc or Tab close it and give the focus back to what opened it (`back`). Says
 * whether it took the key; the rest (→ into a submenu, Return) is the menu's own.
 */
export function menuKeys(e: ReactKeyboardEvent, box: HTMLElement | null, close: () => void, back?: HTMLElement | null): boolean {
  const all = [...(box?.querySelectorAll<HTMLElement>("[role^=menuitem]:not(:disabled)") ?? [])];
  const i = all.indexOf(document.activeElement as HTMLElement);
  const go = { ArrowDown: (i + 1) % all.length, ArrowUp: i <= 0 ? all.length - 1 : i - 1, Home: 0, End: all.length - 1 }[e.key];
  if (go !== undefined) {
    e.preventDefault();
    all[go]?.focus();
    return true;
  }
  if (e.key === "Escape" || e.key === "Tab") {
    e.preventDefault();
    e.stopPropagation();
    close();
    if (back?.isConnected) back.focus();
    return true;
  }
  return false;
}

/**
 * The one menu of the app (统一稿 A): drawn over the page (opaque), under the element it opened from and
 * aligned to its left edge (`align` right: its right edge), above it when there is no room below. Arrows,
 * Home and End move, Esc or a press outside closes; opened by the keyboard, its first item has the focus.
 * It is drawn on the page itself: inside a card with a backdrop filter, fixed would place it by the card.
 */
export function PopMenu({ label, items, anchor, keyboard, onClose, align = "left" }: { label: string; items: MenuEntry[]; anchor: HTMLElement; keyboard: boolean; onClose: () => void; align?: "left" | "right" }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<CSSProperties>({ left: -9999, top: 0 });
  useGoes(ref);
  useLayoutEffect(() => {
    const el = ref.current!;
    const r = anchor.getBoundingClientRect();
    const top = r.bottom + 4 + el.offsetHeight > innerHeight - 8 ? r.top - 4 - el.offsetHeight : r.bottom + 4;
    const left = Math.max(8, Math.min(align === "right" ? r.right - el.offsetWidth : r.left, innerWidth - 8 - el.offsetWidth));
    setPos({ left, top, transformOrigin: growFrom(el, left, top, (r.left + r.right) / 2, r.top) });
    (keyboard ? el.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)") : el)?.focus();
  }, [anchor, keyboard, align]);
  useEffect(() => {
    // Its own anchor toggles it (on click), so a press there isn't outside.
    const outside = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && !anchor.contains(e.target as Node) && onClose();
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", onClose);
    };
  }, [anchor, onClose]);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    menuKeys(e, ref.current, onClose, anchor);
  };
  return createPortal(
    <div className="vmenu" role="menu" aria-label={label} tabIndex={-1} ref={ref} style={pos} onKeyDown={onKeyDown}>
      {items.map((it) => [
        it.sep && <div key={`sep:${it.id}`} className="msep" role="separator" />,
        <button
          key={it.id}
          className={`mi ${it.danger ? "danger" : ""}`}
          role="menuitem"
          tabIndex={-1}
          disabled={it.disabled}
          onMouseMove={(e) => e.currentTarget.focus()}
          onClick={() => (onClose(), it.run())}
        >
          {it.icon && <Icon name={it.icon} className="sm" />}
          <span>{it.label}</span>
        </button>,
      ])}
    </div>,
    document.body,
  );
}

/** Where a menu opens: a point, the menu to its right (or, align "right", to its left), and whether by key. */
export type MenuPoint = { x: number; y: number; align?: "left" | "right"; key?: boolean; back?: HTMLElement };

/**
 * A small menu at a point, beside or in place of another one (a session's ⋯ menu, its context menu): what it offers is
 * given, and may come later (`filled`: placed again with it). The app's menu keys, Esc back to what opened it
 * (工单 #291 #47); ← too, as it opens beside another menu.
 */
export function MenuAt({ at, label, className = "", filled, onClose, children }: { at: MenuPoint; label: string; className?: string; filled?: unknown; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<CSSProperties>({ left: -9999, top: at.y });
  useGoes(ref);
  useLayoutEffect(() => {
    const el = ref.current!;
    let left = at.align === "right" ? at.x - el.offsetWidth : at.x;
    if (left + el.offsetWidth > innerWidth - 8) left = innerWidth - 8 - el.offsetWidth;
    const top = at.y + el.offsetHeight > innerHeight - 8 ? Math.max(8, innerHeight - 8 - el.offsetHeight) : at.y;
    left = Math.max(8, left);
    setPos({ left, top, transformOrigin: growFrom(el, left, top, at.x, at.y) });
    (at.key ? el.querySelector<HTMLElement>("[role=menuitem]:not(:disabled)") : el)?.focus();
  }, [at, filled]);
  useEffect(() => {
    const outside = (e: MouseEvent) => !ref.current?.contains(e.target as Node) && onClose();
    document.addEventListener("mousedown", outside);
    window.addEventListener("blur", onClose);
    return () => {
      document.removeEventListener("mousedown", outside);
      window.removeEventListener("blur", onClose);
    };
  }, [onClose]);
  const onKeyDown = (e: ReactKeyboardEvent) => {
    e.stopPropagation();
    if (menuKeys(e, ref.current, onClose, at.back) || e.key !== "ArrowLeft") return;
    e.preventDefault();
    onClose();
    if (at.back?.isConnected) at.back.focus();
  };
  return (
    <div className={`vmenu ${className}`} role="menu" aria-label={label} tabIndex={-1} ref={ref} style={pos} onClick={(e) => e.stopPropagation()} onKeyDown={onKeyDown} onContextMenu={(e) => e.stopPropagation()}>
      {children}
    </div>
  );
}

/**
 * A link to the Connect guide (Settings › Connect), at one line ("deepseek",
 * "claude", "codex", "custom", "assistants") when given: from the places a
 * person looks for how to connect an agent (docs/accounts.md §3).
 */
export function ConnectLink({ line, children }: { line?: string; children: ReactNode }) {
  return (
    <button type="button" className="link" onClick={() => window.aide?.openSettings(line ? `connect/${line}` : "connect")}>
      {children}
    </button>
  );
}

/**
 * A page that fails to draw says so, with a way to draw it again, instead of blanking the window (工单 #291 #1).
 * It starts over when what it shows changes (`page`).
 */
export class PageBoundary extends Component<{ page: string; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  componentDidCatch(e: unknown) {
    console.error("page failed to draw", e);
  }
  componentDidUpdate(previous: { page: string }) {
    if (this.state.failed && previous.page !== this.props.page) this.setState({ failed: false });
  }
  render() {
    return this.state.failed ? <PageFailed retry={() => this.setState({ failed: false })} /> : this.props.children;
  }
}

function PageFailed({ retry }: { retry: () => void }) {
  const { t } = useTranslation("common");
  return (
    <div className="page-failed" role="alert">
      <p>{t("pageFailed")}</p>
      <button type="button" className="btn" onClick={retry}>
        {t("pageRetry")}
      </button>
    </div>
  );
}

type CopyState = "idle" | "copied" | "failed";

/**
 * Copies text and says so for a moment, then goes back; a copy the system refused says that instead of
 * "Copied" (工单 #291 #19). One hook for every copy button.
 */
export function useCopy(ms = 2000): { state: CopyState; copy: (text: string) => Promise<boolean> } {
  const [state, setState] = useState<CopyState>("idle");
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  const copy = useCallback(
    async (text: string) => {
      let ok = true;
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        ok = false;
      }
      setState(ok ? "copied" : "failed");
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setState("idle"), ms);
      return ok;
    },
    [ms],
  );
  return { state, copy };
}

/** A copy button: its label, then "Copied" (or that it could not) for a moment. */
export function CopyButton({ text, label, onCopied, className = "btn sm", icon = true }: { text: string; label: string; onCopied?: () => void; className?: string; icon?: boolean }) {
  const { t } = useTranslation("common");
  const { state, copy } = useCopy();
  return (
    <button type="button" className={className} onClick={() => void copy(text).then((ok) => ok && onCopied?.())}>
      {icon && <Icon name={state === "copied" ? "check" : "copy"} className="sm" />}
      {state === "copied" ? t("copied") : state === "failed" ? t("copyFailed") : label}
    </button>
  );
}

/**
 * Why the button beside it can't be pressed yet, in a few words (工单 #291 #37); the button takes it as its title and
 * aria-describedby, so a pointer and a screen reader hear it too.
 */
export function WhyOff({ id, why }: { id: string; why: string }) {
  return why ? <span id={id} className="why-off">{why}</span> : null;
}

/**
 * Return in a form not yet complete: on to the next field still empty after the one typed in, round to the first
 * (工单 #291 #41). skip: fields that may stay empty. Whether it moved; when not, the form is complete as far as
 * empties go.
 */
export function focusNextEmpty(form: HTMLFormElement, skip: (input: HTMLInputElement) => boolean = () => false): boolean {
  const fields = [...form.querySelectorAll<HTMLInputElement>("input")].filter(
    (i) => !i.disabled && !i.readOnly && i.type !== "hidden" && i.type !== "checkbox" && i.type !== "radio" && !skip(i),
  );
  const at = fields.indexOf(document.activeElement as HTMLInputElement);
  const order = at < 0 ? fields : [...fields.slice(at + 1), ...fields.slice(0, at + 1)];
  const next = order.find((i) => i.value.trim() === "" && i !== document.activeElement);
  next?.focus();
  return next !== undefined;
}

/** A password field with its show and hide button beside it (工单 #291 #41). */
export function PasswordInput(p: Omit<InputHTMLAttributes<HTMLInputElement>, "type">) {
  const { t } = useTranslation("common");
  const [shown, setShown] = useState(false);
  return (
    <span className="pw-in">
      <input {...p} type={shown ? "text" : "password"} spellCheck={false} />
      <button
        type="button"
        className="pw-eye"
        aria-label={t(shown ? "reveal.hide" : "reveal.show")}
        title={t(shown ? "reveal.hide" : "reveal.show")}
        aria-pressed={shown}
        aria-controls={p.id}
        disabled={p.disabled}
        onClick={() => setShown((v) => !v)}
      >
        <Icon name={shown ? "eyeOff" : "eye"} />
      </button>
    </span>
  );
}

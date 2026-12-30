import { useEffect, useRef, useState } from "react";
import { Code, ConnectError } from "@connectrpc/connect";
import { equals } from "@bufbuild/protobuf";
import { WakeRequestSchema, WakeSchema, type Wake, type WakeProblem, type WakeRequest } from "@aide/proto/local";
import { i18n } from "../../shared/i18n";
import { local } from "./api";
import { keepSame } from "./tracked";

// Doorbells waiting on the owner (工单 #228, #229): the ones the owner's agents asked for, and those that don't get
// through. Both are "Needs You" rows; a request opens its approval.

export type Doorbells = { requests: WakeRequest[]; wakes: Wake[] };

export const noDoorbells: Doorbells = { requests: [], wakes: [] };

/** How often the window asks again: a request lasts 30 minutes, and a ring that fails shows within a minute. */
const every = 20_000;
/** How long to back off after Unimplemented before trying again (unless the daemon reconnects or upgrades sooner). */
const unimplementedBackoff = 5 * 60_000;

/**
 * The owner's doorbell requests and doorbells, read now, every 20 s while on, and again once a sheet closes (it may
 * have set one up). An Unimplemented answer backs off and retries once the daemon reconnects or changes version.
 */
export function useDoorbells(on: boolean, sheetOpen: boolean, version = ""): Doorbells {
  const [d, setD] = useState<Doorbells>(noDoorbells);
  const retryAt = useRef(0);
  useEffect(() => {
    retryAt.current = 0;
  }, [on, version]);
  useEffect(() => {
    if (!on || sheetOpen) return;
    let live = true;
    const read = () => {
      if (retryAt.current > Date.now()) return;
      void Promise.all([local.listWakeRequests({}), local.listWakes({ clientId: "" })]).then(
        ([r, w]) => {
          if (!live) return;
          retryAt.current = 0;
          // The ones held when nothing in them changed: asking again draws nothing.
          setD((was) => {
            const requests = keepSame(was.requests, r.requests, (a, b) => equals(WakeRequestSchema, a, b));
            const wakes = keepSame(was.wakes, w.wakes, (a, b) => equals(WakeSchema, a, b));
            return requests === was.requests && wakes === was.wakes ? was : { requests, wakes };
          });
        },
        (e) => {
          if (live && ConnectError.from(e).code === Code.Unimplemented) {
            retryAt.current = Date.now() + unimplementedBackoff;
            setD(noDoorbells);
          }
        },
      );
    };
    read();
    const t = setInterval(read, every);
    return () => {
      live = false;
      clearInterval(t);
    };
  }, [on, sheetOpen, version]);
  return d;
}

/**
 * Where the relay's ring stopped, in the app's words; for a step it has no words for (a newer relay's), that the relay
 * couldn't reach it — never the relay's own English (工单 #235).
 */
export function stepText(step: string, target: string, reason: string): string {
  if (!step || step === "http") return reason;
  return i18n.t(`sheets:wake.reasonStep.${step}`, { target, defaultValue: i18n.t("sheets:wake.reasonUnreachable") });
}

/** What is wrong with a request's webhook or key, in the app's words; one it has none for, which part to check (工单 #235). */
export function problemText(p: Pick<WakeProblem, "field" | "code" | "message">): string {
  return i18n.t(`sheets:wake.problem.${p.field}.${p.code}`, { defaultValue: i18n.t(`sheets:wake.problemOther.${p.field}`, { defaultValue: i18n.t("sheets:wake.problemOther.any") }) });
}

export { unwell, urlProblem } from "./wakeLogic";

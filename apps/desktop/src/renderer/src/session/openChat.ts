import { useEffect, useRef } from "react";

// What the conversation on the open session's page does for the app menu (commands.ts): find in it, and go to the
// owner's message before or after. Nothing while it is not in sight (its changes over it, another page).

type Acts = {
  /** Opens its find bar; false when the keyboard is in that bar already: the command then goes to the search of every task. */
  find: () => boolean;
  step: (d: 1 | -1) => void;
};
const acts: Partial<Acts> = {};
export const openChat: Readonly<Partial<Acts>> = acts;

/** Offers it while the component is there and gives one. */
export function useOpenChat<K extends keyof Acts>(act: K, run: Acts[K] | undefined) {
  const latest = useRef(run);
  latest.current = run;
  const offered = run !== undefined;
  useEffect(() => {
    if (!offered) return;
    const mine = ((...a: [never]) => latest.current?.(...a)) as Acts[K];
    acts[act] = mine;
    return () => void (acts[act] === mine && delete acts[act]);
  }, [act, offered]);
}

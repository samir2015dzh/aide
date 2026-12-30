import { useEffect, useRef, type ReactNode } from "react";
import { clearPersonaCache } from "./bots/roster";
import { clearSentFiles } from "./session/sentFiles";
import { AideProvider, useStore } from "./store";

/** What the main window and Settings are drawn in: what aided says, kept to the account signed in. */
export function World({ children }: { children: ReactNode }) {
  return <AideProvider><AccountCacheGuard />{children}</AideProvider>;
}

/** Clears per-window in-memory caches (personas, picture blob URLs) when signing out or switching accounts. */
function AccountCacheGuard() {
  const st = useStore();
  const prevOwner = useRef<string | null>(null);
  useEffect(() => {
    const s = st.status;
    if (!s) return;
    const member = (s.initialized || s.machineOnly) && !s.signedOut && !s.removed && s.ownerId !== "";
    const cur = member ? s.ownerId : "";
    if (prevOwner.current !== null && prevOwner.current !== cur) {
      clearSentFiles();
      clearPersonaCache();
    }
    prevOwner.current = cur;
  }, [st.status]);
  return null;
}

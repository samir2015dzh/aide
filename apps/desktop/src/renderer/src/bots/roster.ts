import { useEffect, useState } from "react";
import type { Persona } from "@aide/proto/identity";
import { roster, whileReconnecting, type Roster } from "@aide/core";
import { local } from "../api";
import { personasChanged } from "../sheets/Contacts";
import { useNow, useStore } from "../store";

// The owner's contacts (docs/personas.md), read once for every bot page and the roster, again when one changes.
let personaCache: Persona[] = [];
let personaGen = 0;
const personaSubs = new Set<() => void>();
function loadPersonas() {
  const g = personaGen;
  local.listPersonas({}).then((r) => {
    if (g !== personaGen) return;
    personaCache = r.personas;
    personaSubs.forEach((f) => f());
  }, () => {});
}

/** Forgets cached personas (signing out, switching accounts). */
export function clearPersonaCache() {
  personaGen++;
  personaCache = [];
  personaSubs.forEach((f) => f());
}

export function usePersonas(): Persona[] {
  const [, tick] = useState(0);
  useEffect(() => {
    const f = () => tick((x) => x + 1);
    personaSubs.add(f);
    if (personaSubs.size === 1) loadPersonas();
    window.addEventListener(personasChanged, loadPersonas);
    return () => (personaSubs.delete(f), window.removeEventListener(personasChanged, loadPersonas));
  }, []);
  return personaCache;
}

/** The roster as last worked out, and from what: every part of the window that shows it asks for the same one. */
let known: { of: unknown[]; roster: Roster } | undefined;

export function useRoster(): Roster {
  const st = useStore();
  const now = useNow(30_000);
  const personas = usePersonas();
  const of = [st.machines, st.clients, st.sessions, now, personas, st.reconnecting];
  if (!known || of.some((x, i) => x !== known!.of[i])) {
    const r = roster(st.machines, st.clients, st.sessions, now, personas);
    // While the link to aided is being restored, every bot says so (工单 #87), not what it was last known as.
    known = { of, roster: st.reconnecting ? whileReconnecting(r) : r };
  }
  return known.roster;
}

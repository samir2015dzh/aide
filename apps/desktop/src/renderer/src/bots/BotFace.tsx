import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Persona } from "@aide/proto/identity";
import type { Bot } from "@aide/core";
import { botLook, botMood, botSeed, personaLook, reactMs, type BotMood } from "@aide/core/avatar";
import { Face, grantApp } from "../components";
import { botDot } from "../Connections";
import { LookSheet } from "../settings/LookSheet";
import { blankPersona, lookFields } from "../sheets/Contacts";
import { useStore } from "../store";

/**
 * A bot's face (工单 #83): its Grok Bot character (BotArk's GrokBotMark), the same on every page — in the look the owner
 * gave it (its contact's, else its grant's), else its seed's; its app's logo on its corner where there is room. Only
 * its real state moves it (botMood: idle, at work by what it does, waiting on the owner, asleep when paused, a moment
 * of done or failed); away or unknown, it rests, faded. The dot on its corner (dot) is its state's colour. still: it
 * rests (where many show at once). edit: a click opens what changes its look (its contact, its grant's look, or a new
 * contact), and it follows the pointer: its own page.
 */
export function BotFace({ b, size = 28, dot = false, still = false, edit = false }: { b: Bot; size?: number; dot?: boolean; still?: boolean; edit?: boolean }) {
  const st = useStore();
  const { t } = useTranslation("common");
  const [look, setLook] = useState(false);
  const mood = useMood(b);
  const face = (
    <span className="bav" style={{ width: size, height: size }} aria-hidden="true">
      <Face seed={botSeed(b)} look={botLook(b)} mood={mood} size={size} app={size >= 34 ? b.agent || (b.client && grantApp(b.client)) : undefined} still={still} follow={edit} />
      {dot && <i className={`dotc ${botDot(b)}`} />}
    </span>
  );
  if (!edit) return face;
  const p = b.personas[0];
  const open = () => {
    if (p) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...p } } });
    else if (b.key.startsWith("m:")) st.set({ sheet: { kind: "persona", draft: { ...blankPersona, ...lookFields(botLook(b)), machineId: b.machineId, agent: b.agent, name: b.name } } });
    else setLook(true);
  };
  return (
    <>
      <button className="bav-edit" title={t("bots.faceEdit")} aria-label={t("bots.faceEdit")} onClick={open}>{face}</button>
      {look && b.client && <LookSheet c={b.client} st={st} close={() => setLook(false)} />}
    </>
  );
}

/** A bot's face's state now; a moment of done or failed is read again once it is over. */
function useMood(b: Bot): BotMood {
  const st = useStore();
  const [, tick] = useState(0);
  const mood = botMood(b, st.sessions, Date.now());
  const brief = mood.state === "finished" || mood.state === "failed";
  useEffect(() => {
    if (!brief) return;
    const id = setTimeout(() => tick((x) => x + 1), reactMs);
    return () => clearTimeout(id);
  }, [brief]);
  return mood;
}

/** A contact's face, on its bot's settings: its own look, its bot's state. */
export function PersonaFace({ b, p, size }: { b: Bot; p: Persona; size: number }) {
  const seed = botSeed(b);
  const mood = useMood(b);
  return (
    <span className="bav" style={{ width: size, height: size }} aria-hidden="true">
      <Face seed={seed} look={personaLook(p, seed)} mood={mood} size={size} />
    </span>
  );
}

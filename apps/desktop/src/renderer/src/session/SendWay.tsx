import { useState } from "react";
import { useTranslation } from "react-i18next";
import { currentTurn, sendWays, type SendWay } from "@aide/core";
import { MessageRoute, type Session } from "@aide/proto/session";
import { Icon } from "../icons";
import { Picker } from "../Picker";

type Choice = { ways: NonNullable<ReturnType<typeof sendWays>>; way: SendWay; choose: (w: SendWay) => void; label: string };

/**
 * The way the next message into s goes, and the send button's words for it (工单 #302); undefined when there is nothing
 * to choose. Steered where the agent takes it, as before there was a choice; the owner's own choice holds for the turn
 * it was made in.
 */
export function useSendWay(s: Session | undefined): Choice | undefined {
  const { t } = useTranslation("session");
  const [chosen, setChosen] = useState<{ turn: string; way: SendWay }>();
  const ways = s && sendWays(s);
  if (!s || !ways) return undefined;
  const turn = `${s.sessionId}/${currentTurn(s)}`;
  const way = !ways.steer ? "queue" : chosen?.turn === turn ? chosen.way : "steer";
  return { ways, way, choose: (w) => setChosen({ turn, way: w }), label: t(way === "steer" ? "way.sendSteer" : "way.sendQueue") };
}

/**
 * Before the send button's arrow while a turn runs (工单 #302): whether this message goes into that turn (插话) or waits
 * for the next one (排队), each said in a sentence in its menu. An agent that takes nothing mid-turn has the first
 * greyed, with why. Stopping the turn is the red button beside it, not a way to send.
 */
export function SendWayChooser({ agent, ways, way, choose }: { agent: string } & Omit<Choice, "label">) {
  const { t } = useTranslation("session");
  const cannot = ways.steer ? undefined : t(ways.why === "agent" ? "way.agentCannot" : "way.othersTurn", { agent });
  return (
    <Picker
      className="sendway"
      label={t("way.label")}
      value={way}
      options={[
        { value: "steer" as SendWay, label: t("way.steer"), sub: cannot ?? t("way.steerHint", { agent }), disabled: !ways.steer },
        { value: "queue" as SendWay, label: t("way.queue"), sub: t("way.queueHint") },
      ]}
      onChange={choose}
    />
  );
}

/** Over a message sent while a turn ran: whether it went into that turn, or waited for its own (工单 #302). */
export function WayLabel({ route }: { route?: MessageRoute }) {
  const { t } = useTranslation("session");
  if (!route) return null;
  const steered = route === MessageRoute.STEERED;
  return (
    <div className={`um-way ${route === MessageRoute.STEER_FAILED ? "failed" : ""}`} data-route={MessageRoute[route]}>
      <Icon name={steered ? "bolt" : "clock"} className="sm" />
      {t(steered ? "way.steered" : route === MessageRoute.QUEUED ? "way.queued" : "way.steerFailed")}
    </div>
  );
}

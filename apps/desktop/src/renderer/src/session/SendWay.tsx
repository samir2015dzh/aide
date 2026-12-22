import { useTranslation } from "react-i18next";
import type { SendWay, sendWays } from "@aide/core";
import { MessageRoute } from "@aide/proto/session";
import { Icon } from "../icons";
import { Segmented } from "../Picker";

/**
 * Over the message box while a turn runs (工单 #302): whether this message goes into that turn (插话) or waits for the
 * next one (排队), and what that means, in a sentence. An agent that takes nothing mid-turn has the first greyed, with
 * why. Stopping the turn is the red button over it, not a way to send.
 */
export function SendWayChooser({ agent, ways, way, onChange }: { agent: string; ways: NonNullable<ReturnType<typeof sendWays>>; way: SendWay; onChange: (w: SendWay) => void }) {
  const { t } = useTranslation("session");
  const cannot = ways.steer ? undefined : t(ways.why === "agent" ? "way.agentCannot" : "way.othersTurn", { agent });
  return (
    <div className="sendway">
      <Segmented
        label={t("way.label")}
        value={way}
        options={[
          { value: "steer" as SendWay, label: t("way.steer"), icon: <Icon name="bolt" className="sm" />, title: cannot ?? t("way.steerHint", { agent }), disabled: !ways.steer },
          { value: "queue" as SendWay, label: t("way.queue"), icon: <Icon name="clock" className="sm" />, title: t("way.queueHint") },
        ]}
        onChange={onChange}
      />
      <span className="sendway-hint" aria-live="polite">{cannot ?? t(way === "steer" ? "way.steerHint" : "way.queueHint", { agent })}</span>
    </div>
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

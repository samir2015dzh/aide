import { useTranslation } from "react-i18next";
import { teamState } from "@aide/core";
import { Icon } from "../icons";
import { useStore, useStored } from "../store";
import { needsYou } from "./Attention";

/**
 * The overview's four numbers at the top (design/aide in the handover): what needs the owner, what is done, what
 * runs, and how many machines are online. They count what the sidebar and the sections below show; they decide nothing.
 */
export function Tiles({ now }: { now: Date }) {
  const { t } = useTranslation("overview");
  const st = useStore();
  const waits = useStored((x) => needsYou(x, now).count);
  const done = useStored((x) => teamState(x.sessions).finished.length);
  const running = useStored((x) => teamState(x.sessions).running.length);
  const online = st.machines.filter((m) => m.online).length;
  const offline = st.machines.length - online;
  const goSection = (id: string, fallback?: () => void) => {
    const el = document.getElementById(id);
    if (el) {
      el.scrollIntoView({ behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth", block: "start" });
      return;
    }
    fallback?.();
  };
  return (
    <div className="ov-tiles" role="group" aria-label={t("tiles.label")}>
      <button type="button" className={`ov-tile need ${waits > 0 ? "on" : ""}`} onClick={() => goSection("ov-attention", () => goSection("ov-unfinished", () => goSection("ov-working")))}>
        <span className="ov-tile-ic" aria-hidden="true"><Icon name="bell" /></span>
        <span className="ov-tile-body">
          <b>{waits}</b>
          <span>{t("tiles.needYou")}</span>
        </span>
      </button>
      <button type="button" className="ov-tile done" onClick={() => goSection("ov-finished", () => goSection("ov-working"))}>
        <span className="ov-tile-ic" aria-hidden="true"><Icon name="check" /></span>
        <span className="ov-tile-body">
          <b>{done}</b>
          <span>{t("tiles.done")}</span>
        </span>
      </button>
      <button type="button" className={`ov-tile run ${running > 0 ? "on" : ""}`} onClick={() => goSection("ov-working")}>
        <span className="ov-tile-ic" aria-hidden="true"><Icon name="bolt" /></span>
        <span className="ov-tile-body">
          <b>{running}</b>
          <span>{t("tiles.running")}</span>
        </span>
      </button>
      <button type="button" className="ov-tile mach" onClick={() => window.aide?.openSettings("machines")}>
        <span className="ov-tile-ic" aria-hidden="true"><Icon name="laptop" /></span>
        <span className="ov-tile-body">
          <b>
            {online}
            <small>/{st.machines.length}</small>
          </b>
          {/* One number and one label, as the three beside it (工单 #140 P19): the offline ones said in the label. */}
          <span>{offline > 0 ? t("tiles.machinesOffline", { count: offline }) : t("tiles.machines")}</span>
        </span>
      </button>
    </div>
  );
}

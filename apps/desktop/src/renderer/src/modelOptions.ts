import type { TFunction } from "i18next";
import type { AgentStatus } from "@aide/proto/machine";
import { defaultModelChoice, modelChoices, modelMaker, modelTag, withCatalogModels } from "@aide/core";
import type { PickerOption } from "./Picker";

/**
 * An agent's model list (工单 #99): each model its specific one ("Opus 5.5", in full below it), the default naming the
 * one it runs; current, a model a conversation runs, listed too when the agent lists it no more. t: the common
 * namespace's.
 */
export function modelOptions(t: TFunction<"common">, agent: AgentStatus | undefined, current = ""): PickerOption<string>[] {
  const a = withCatalogModels(agent); // Antigravity's: the models its sessions offered (工单 #187 返修)
  const d = defaultModelChoice(a);
  return [
    { value: "", label: d ? t("composer.defaultModelIs", { model: d.title }) : t("composer.defaultModel"), sub: d?.detail || undefined },
    ...modelChoices(a?.name ?? "", a?.models ?? [], current).map((c) => ({ value: c.value, label: c.title, sub: c.detail || (c.unknown ? t("composer.modelUnknown") : undefined) })),
  ];
}

/**
 * The model chip's face in a composer, as the phone's (工单 #203 B): its maker's logo (the agent's when it can't be
 * told) and a very short name ("Neon", "Opus"); the default model's when none is chosen.
 */
export function modelFace(agent: AgentStatus | undefined, name: string, value: string): { logo: string; tag: string } {
  const a = withCatalogModels(agent);
  const choices = modelChoices(name, a?.models ?? [], value);
  const picked = value ? choices.find((c) => c.value === value) : defaultModelChoice(a);
  if (!picked) return { logo: name, tag: "" };
  return { logo: modelMaker([picked.value, picked.detail, picked.title].join(" ")) ?? name, tag: modelTag(picked.title, choices.map((c) => c.title)) };
}

/** An effort as short as the composer's mark beside the gauge shows it ("" the default: none). t: the common namespace's. */
export function effortMark(t: TFunction<"common">, effort: string): string {
  if (!effort) return "";
  return t(`composer.effortMarks.${effort}`, { defaultValue: t(`firstrun:prepare.efforts.${effort}`, { defaultValue: effort }) }).slice(0, 6);
}

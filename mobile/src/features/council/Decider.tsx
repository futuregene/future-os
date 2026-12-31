import type { CouncilSnapshot } from "@future-os/remote-protocol";
import { useLayoutEffect, useRef } from "react";
import { useAppDialog } from "../../components/useAppDialog";
import { SettingsSwitch } from "../settings/SettingsPrimitives";
import type { Controller } from "./useCouncil";
import { confirmAction, useWords, type Words } from "./ui";

// A native dialog can outlive its draft, project or page. A late confirmation
// must not send excerpts or replace results after the user navigates away.
export function useCouncilConfirm(c: Controller, disabled: boolean, review?: unknown) {
  const w = useWords();
  const confirmation = useRef(0);
  useLayoutEffect(() => () => { confirmation.current++; }, [disabled, review]);
  return (title: string, detail: string, proceed: () => void, label?: string) => {
    if (disabled) return;
    const ticket = ++confirmation.current;
    confirmAction(w, title, `${c.host}\n${detail}`, () => {
      if (ticket !== confirmation.current || !c.live()) return;
      confirmation.current++;
      proceed();
    }, label);
  };
}

export function scanNotice(w: Words, global = false, history = false) {
  if (global && history) return w("将向默认模型的服务商发送待整理会话摘要、已有项目名称，以及每个项目最多两段会话的标题和需求摘录。可能含私密内容，使用模型可能产生费用。只更新建议。",
    "Conversation summaries and existing project names go to your default model’s provider, along with titles and request excerpts from up to two conversations per project. This may include private information. Charges may apply. Only suggestions change.");
  return global
    ? w("将把会话摘要（可能含私密内容）和已有项目名称发给默认模型的服务商。可能产生费用，只更新建议。", "Conversation summaries and existing project names go to your default model’s provider and may include private information. Charges may apply. Only suggestions change.")
    : w("将把会话和项目摘要发给服务商，可能产生费用。只更新建议。", "Conversation and project summaries go to the provider. Charges may apply. Only suggestions change.");
}

export function deciderHistory(w: Words) {
  return w("Decider 会将清理后的工作区名称、会话标题、你的需求片段，以及项目名称、目标和描述发给 Future 平台，消耗账号额度。",
    "Decider sends cleaned workspace names, titles and excerpts from your requests, plus project names, goals and descriptions, to the Future platform. This uses account credits.");
}

export function DeciderSwitch({ c, host, checking, setting }: {
  c: Pick<Controller, "blocked" | "send"> & { data?: CouncilSnapshot }; host: string; checking: boolean; setting: NonNullable<CouncilSnapshot["decider"]>;
}) {
  const w = useWords();
  const { alert, dialog } = useAppDialog();
  const disabled = checking || c.blocked("setDecider");
  const consent = useRef(0);
  useLayoutEffect(() => () => { consent.current++; }, [c.data, disabled, host]);
  const intent = c.data?.autoIntent === true && w(
    "点发送时，Decider 可将清理后的需求和项目名称发给 Future 平台以判断意图。也可协助整理会话和选择模型。使用时消耗账号额度。",
    "When you tap Send, Decider can share your sanitized request and project names with the Future platform to understand your intent. It can also help file conversations and select models. Uses account credits.");
  const dispatch = w(
    "在「自动分工」模式下，Decider 可从符合条件的模型中为新工作自动选派模型，无需先请求建议。推荐和自动选派都会将工作阶段、草稿片段和候选模型名称发给 Future 平台。不改变默认模型、固定模型和已有会话的模型。",
    "In Automatic mode, Decider can choose among eligible models for new work without a suggestion request. For suggestions and automatic selection, it sends the work stage, draft excerpts and candidate model names to the Future platform. Default and fixed models stay unchanged. Existing conversations keep their models.");
  function change(enabled: boolean) {
    if (disabled || enabled === setting.enabled) return;
    const ticket = ++consent.current;
    const save = () => {
      if (ticket !== consent.current) return;
      consent.current++;
      void c.send({ op: "setDecider", enabled, revision: setting.revision });
    };
    if (!enabled) { save(); return; }
    const filing = c.data?.autoOrganize && !c.data.organizeLocalOnly
      ? w("这台电脑已开启自动整理。启用后，Decider 可在后台整理会话，无需逐次确认。", "Automatic filing is on. Decider can file conversations in the background without asking each time.")
      : c.data?.autoOrganize && c.data.organizeLocalOnly && w("自动整理仍只在本机进行，不调用模型。", "Automatic filing stays local without model calls.");
    const message = [host, intent, filing, w("整理历史会话或自动整理新会话时：", "For history scans and automatic filing:"), deciderHistory(w), dispatch].filter(Boolean);
    alert(w("开启 Decider？", "Enable Decider?"), message.join("\n"), [
      { text: w("取消", "Cancel"), style: "cancel" }, { text: w("开启", "Enable"), onPress: save },
    ]);
  }
  return <>
    {dialog}
    <SettingsSwitch label="Decider" value={setting.enabled} disabled={disabled} onChange={change}
      description={intent || w("协助整理会话、建议项目和模型。默认关闭，使用时消耗账号额度。",
        "Helps file conversations and suggest projects and models. Off by default. Uses account credits. ") + dispatch} />
  </>;
}

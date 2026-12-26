// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1628 / Row 2068: whether agents may send texts from a machine. Follows the live agent_texts feed while Settings shows it; a machine that sends no texts has no switch.
import { useEffect } from "react"
import { setAppAgentSwitchRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import { messagesStatusResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { agentTextsId, agentTextsSwitchFromReply, agentTextsSwitchResource } from "@chariox/terminal-domain/dist/data/app-agent-rules-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

export function useAgentTexts(navigator: Pick<Navigator, "requestKernel" | "watchKernelResource">, kernelId: KernelId) {
  const messages = useResource(messagesStatusResource, kernelId, undefined)
  const view = useResource(agentTextsSwitchResource, kernelId, undefined)
  const sendsTexts = messages.state === "data" && messages.data.sms_capable
  const { run } = useOptimisticResourceAction("agent-texts.set", {
    resource: agentTextsSwitchResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, value: AppAgentSwitch) => value,
    send: async (value: AppAgentSwitch) => {
      const next = agentTextsSwitchFromReply(await navigator.requestKernel(kernelId, setAppAgentSwitchRequest(agentTextsId, "send", value)))
      if (!next) throw Error("The machine did not confirm the change.")
      return next
    },
    failureMessage: "Couldn’t change whether agents may send texts",
  })
  useEffect(() => navigator.watchKernelResource(kernelId, messagesStatusResource, undefined, {}, () => {}), [navigator, kernelId])
  useEffect(() => {
    if (!sendsTexts) return
    return navigator.watchKernelResource(kernelId, agentTextsSwitchResource, undefined, {}, () => {})
  }, [navigator, kernelId, sendsTexts])
  return { value: sendsTexts && view.state === "data" ? view.data : null, setValue: run }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1628 / Row 2068: whether agents may send texts from a machine. Follows the live agent_texts feed while Settings shows it; a machine that sends no texts has no switch.
import { useCallback, useEffect, useState } from "react"
import { listAppAgentRulesRequest, setAppAgentSwitchRequest } from "@chariox/kernel-client/notifications"
import type { AppAgentSwitch } from "@chariox/kernel-client/kernel-types"
import { messagesStatusResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { agentTextsId, agentTextsSwitchFromReply, agentTextsSwitchResource } from "@chariox/terminal-domain/dist/data/app-agent-rules-resource.js"
import { reportBackgroundReadError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useOptimisticResourceAction } from "./use-action.js"
import { useResource } from "./use-resource.js"

type TextsReadStatus = "pending" | "unsupported" | "error"

function isUnsupportedTextsReply(reply: unknown): boolean {
  if (!reply || typeof reply !== "object") return false
  const failed = (reply as { AppRequestFailed?: { code?: unknown } }).AppRequestFailed
  return failed?.code === "not_found" || failed?.code === "unsupported"
}

export function useAgentTexts(navigator: Pick<Navigator, "requestKernel" | "watchKernelResource">, kernelId: KernelId) {
  const store = useDataStore()
  const messages = useResource(messagesStatusResource, kernelId, undefined)
  const view = useResource(agentTextsSwitchResource, kernelId, undefined)
  const sendsTexts = messages.state === "data" && messages.data.sms_capable
  const [status, setStatus] = useState<{ readonly kernelId: KernelId; readonly state: TextsReadStatus }>({ kernelId, state: "pending" })
  const [retryEpoch, setRetryEpoch] = useState(0)
  const statusState: TextsReadStatus = status.kernelId === kernelId ? status.state : "pending"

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

  useEffect(() => {
    if (!sendsTexts || view.state === "data" || store.view(agentTextsSwitchResource, kernelId, undefined).state === "data") return
    let current = true
    setStatus({ kernelId, state: "pending" })
    void navigator.requestKernel(kernelId, listAppAgentRulesRequest(agentTextsId)).then(reply => {
      if (!current) return
      if (store.view(agentTextsSwitchResource, kernelId, undefined).state === "data") return
      const parsed = agentTextsSwitchFromReply(reply)
      if (parsed) {
        store.put(agentTextsSwitchResource, kernelId, undefined, parsed)
        return
      }
      if (isUnsupportedTextsReply(reply)) {
        setStatus({ kernelId, state: "unsupported" })
        return
      }
      reportBackgroundReadError("agent-texts.read", new Error("The machine did not return the text-sending setting."))
      setStatus({ kernelId, state: "error" })
    }, error => {
      if (!current) return
      reportBackgroundReadError("agent-texts.read", error)
      setStatus({ kernelId, state: "error" })
    })
    return () => { current = false }
  }, [navigator, kernelId, sendsTexts, view.state, store, retryEpoch])

  const retry = useCallback(() => {
    setStatus({ kernelId, state: "pending" })
    setRetryEpoch(n => n + 1)
  }, [kernelId])

  const value = sendsTexts && view.state === "data" ? view.data : null
  const error = sendsTexts && value === null && statusState === "error"
  const pending = sendsTexts && value === null && statusState === "pending"
  return { value, pending, error, retry, setValue: run }
}

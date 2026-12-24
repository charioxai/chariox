// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState, useSyncExternalStore } from "react"
import { agentInstructionsMinimumProtocolVersion, agentInstructionsResource, loadAgentInstructions, plainFailureText, saveAgentInstructions, type AgentRef, type Navigator } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"

/** One agent's lasting instructions: what was last known at once, then the machine's answer. */
export function useAgentInstructions(navigator: Navigator, agent: AgentRef) {
  const store = useDataStore()
  const { kernelId, sessionId, agentId } = agent
  const view = useResource(agentInstructionsResource, kernelId, { sessionId, agentId })
  const available = useSyncExternalStore(navigator.kernels.subscribe, () => {
    const connectivity = navigator.kernels.get().byId[kernelId]?.connectivity
    return connectivity?.state === "connected" && (connectivity.protocol ?? 0) >= agentInstructionsMinimumProtocolVersion
  })
  const [attempt, setAttempt] = useState(0)
  const [failure, setFailure] = useState<string | null>(null)
  useEffect(() => {
    if (!available) return
    let live = true
    setFailure(null)
    loadAgentInstructions(navigator, { kernelId, sessionId, agentId }).then(
      value => { if (live) store.put(agentInstructionsResource, kernelId, { sessionId, agentId }, value) },
      error => {
        if (!live) return
        reportUiError("agent-instructions.load", error)
        setFailure(plainFailureText(error, "The machine did not answer."))
      },
    )
    return () => { live = false }
  }, [available, attempt, navigator, store, kernelId, sessionId, agentId])
  return {
    available,
    value: view.state === "data" ? view.data : null,
    /** Why the last load failed; null while it runs. */
    failure,
    retry: () => setAttempt(count => count + 1),
    save: async (text: string) => {
      store.put(agentInstructionsResource, kernelId, { sessionId, agentId }, await saveAgentInstructions(navigator, agent, text))
    },
  }
}

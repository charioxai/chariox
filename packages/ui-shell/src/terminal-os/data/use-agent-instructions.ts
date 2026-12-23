// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { agentInstructionsMinimumProtocolVersion, agentInstructionsResource, loadAgentInstructions, saveAgentInstructions, type AgentRef, type Navigator } from "@chariox/terminal-domain"
import { reportUiError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"

/** One agent's lasting instructions: what was last known at once, then the machine's answer. */
export function useAgentInstructions(navigator: Navigator, agent: AgentRef) {
  const store = useDataStore()
  const { kernelId, sessionId, agentId } = agent
  const view = useResource(agentInstructionsResource, kernelId, { sessionId, agentId })
  const connectivity = navigator.kernels.get().byId[kernelId]?.connectivity
  const available = connectivity?.state === "connected" && (connectivity.protocol ?? 0) >= agentInstructionsMinimumProtocolVersion
  useEffect(() => {
    if (!available) return
    let live = true
    loadAgentInstructions(navigator, { kernelId, sessionId, agentId }).then(
      value => { if (live) store.put(agentInstructionsResource, kernelId, { sessionId, agentId }, value) },
      error => { if (live) reportUiError("agent-instructions.load", error) },
    )
    return () => { live = false }
  }, [available, navigator, store, kernelId, sessionId, agentId])
  return {
    available,
    value: view.state === "data" ? view.data : null,
    save: async (text: string) => {
      store.put(agentInstructionsResource, kernelId, { sessionId, agentId }, await saveAgentInstructions(navigator, agent, text))
    },
  }
}

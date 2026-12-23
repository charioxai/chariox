// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The agent this person last focused in this browser. Focus is per person and browser, like the focus of any desktop:
// closing every window leaves the Prompt bar on that agent, and New Room is the composer only before the first focus.
import type { AgentRef, ClientStorage, ClientStorageKey, KernelId } from "@chariox/terminal-domain"

const key = (principal: string): ClientStorageKey<AgentRef> => ({
  name: `chariox.os.v1.prompt-focus.${principal}`,
  serialize: JSON.stringify,
  parse: stored => {
    try {
      const value = JSON.parse(stored) as Partial<Record<keyof AgentRef, unknown>> | null
      return value && typeof value === "object" && typeof value.kernelId === "string" && typeof value.sessionId === "string" && typeof value.agentId === "string"
        ? { kernelId: value.kernelId as KernelId, sessionId: value.sessionId, agentId: value.agentId } : undefined
    } catch { return undefined }
  },
})

export const readPromptFocus = (storage: ClientStorage, principal: string): AgentRef | null => storage.read(key(principal)) ?? null

/** A failed save only costs the next page its remembered focus, so it is not worth a message. */
export const savePromptFocus = (storage: ClientStorage, principal: string, agent: AgentRef) => { storage.write(key(principal), { kernelId: agent.kernelId, sessionId: agent.sessionId, agentId: agent.agentId }) }

/** Retires a previously remembered Room focus when the person explicitly switches to an Assistant, without creating a storage key when none existed. */
export const clearPromptFocus = (storage: ClientStorage, principal: string) => {
  if (readPromptFocus(storage, principal) === null) return
  storage.write(key(principal), null as unknown as AgentRef)
}

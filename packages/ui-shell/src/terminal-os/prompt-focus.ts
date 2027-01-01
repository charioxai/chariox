// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AgentRef, ClientStorageKey, KernelId } from "@chariox/terminal-domain"

/** The person's focus on this screen. Windows can close independently of their conversation. */
export type PromptFocus = { kind: "room"; agent: AgentRef } | { kind: "assistant"; key: string; draftId?: string }

/** Where unsent text lies that was typed with nobody in focus. It is only read to show the text again after a reload while lists load; it is never a focus and never decides where a prompt goes. */
export type UnsentPlace = { key: string; draftId: string }

export const unsentPlaceKey = (principal: string): ClientStorageKey<UnsentPlace | null> => ({
  name: `chariox.os.v1.unsent-place.${principal}`,
  perTab: true,
  serialize: JSON.stringify,
  parse: stored => {
    try {
      const row = JSON.parse(stored)
      return typeof row?.key === "string" && row.key && typeof row.draftId === "string" && row.draftId ? { key: row.key, draftId: row.draftId } : undefined
    } catch { return undefined }
  },
})

export const focusKey = (principal: string): ClientStorageKey<PromptFocus | null> => ({
  name: `chariox.os.v1.conversation-focus.${principal}`,
  perTab: true,
  serialize: JSON.stringify,
  parse: stored => {
    try {
      const row = JSON.parse(stored)
      if (row?.kind === "assistant" && typeof row.key === "string" && row.key) {
        return {
          kind: "assistant",
          key: row.key,
          ...(typeof row.draftId === "string" && row.draftId ? { draftId: row.draftId } : {}),
        }
      }
      const agent = row?.agent
      if (row?.kind === "room" && [agent?.kernelId, agent?.sessionId, agent?.agentId].every(id => typeof id === "string" && id)) {
        return { kind: "room", agent: { kernelId: agent.kernelId as KernelId, sessionId: agent.sessionId, agentId: agent.agentId } }
      }
    } catch { return undefined }
    return undefined
  },
})

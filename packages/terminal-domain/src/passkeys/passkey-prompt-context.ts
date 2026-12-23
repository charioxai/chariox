// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { PasskeyPrompt } from "./passkey-prompts.js"
import { readStringField } from "../platform/kernel-response.js"

/** Resolve display context from the same kernel's session, never the focused pane.
 * Never derive identity from authorization prose or requester-controlled paths. */
export function passkeyPromptContext(prompt: PasskeyPrompt, response: Record<string, unknown>): PasskeyPrompt {
  const session = (response.SessionState as { session?: Record<string, unknown> } | undefined)?.session
  if (!session || session.id !== prompt.sessionId) return prompt
  const interactions = Array.isArray(session.active_interactions) ? session.active_interactions : []
  const interaction = interactions.find(item => item?.id === prompt.interactionId)
  // The request's structured interaction id binds it to a kernel sudo record.
  const listed = response.KernelAccessGrantsListed as { sudo_turns?: unknown } | undefined
  const turns = Array.isArray(listed?.sudo_turns) ? listed.sudo_turns : []
  const turn = prompt.kind === "sudo" ? turns.find(item => item?.session_id === prompt.sessionId
    && typeof item?.entry_id === "string"
    && (prompt.interactionId === item.entry_id || prompt.interactionId.startsWith(`${item.entry_id}:extend:`)
      || prompt.interactionId.startsWith(`${item.entry_id}:scope:`))) : null
  const resolvedAgentId = readStringField(interaction, "agent_id") ?? readStringField(turn, "agent_id")
  const agents = Array.isArray(session.agents) ? session.agents : []
  const agent = agents.find(item => item?.id === resolvedAgentId)
  return { ...prompt, sessionAlias: readStringField(session, "alias") ?? prompt.sessionAlias,
    agentLabel: resolvedAgentId ? readStringField(agent, "alias") ?? resolvedAgentId : null }
}

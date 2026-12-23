// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Hiding keeps an agent out of the Room's panes while the kernel lets its work go on; the kernel unhides it when the work is over. */
export function hideAgentRequest(sessionId: string, agentId: string, hidden: boolean) {
  return { HideAgent: { session_id: sessionId, agent_id: agentId, hidden } }
}

/** Row 1256: hide or show every sub-agent below `agentId` in kernel state without stopping or deleting any of them. */
export function hideSubAgentsRequest(sessionId: string, agentId: string, hidden: boolean) {
  return { HideSubAgents: { session_id: sessionId, agent_id: agentId, hidden } }
}

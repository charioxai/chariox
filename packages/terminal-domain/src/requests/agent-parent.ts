// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Moves an agent, with everything below it, under another agent of its Room; `null` makes it a Room agent. The agent keeps its id and history. */
export function setAgentParentRequest(sessionId: string, agentId: string, parentAgentId: string | null) {
  return { SetAgentParent: { session_id: sessionId, agent_id: agentId, parent_agent_id: parentAgentId } }
}

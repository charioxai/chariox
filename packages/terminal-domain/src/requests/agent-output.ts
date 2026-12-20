// SPDX-License-Identifier: AGPL-3.0-only
/** Tells the kernel the person has seen what an agent last finished; the kernel owns the unread mark. */
export function acknowledgeAgentOutputSeenRequest(sessionId: string, agentId: string) {
  return {
    AcknowledgeAgentOutputSeen: {
      session_id: sessionId,
      agent_id: agentId,
    },
  }
}

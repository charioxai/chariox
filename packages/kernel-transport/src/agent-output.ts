// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** Tells the kernel the person has seen what an agent last finished; the kernel owns the unread mark. */
export function acknowledgeAgentOutputSeenRequest(sessionId: string, agentId: string) {
  return {
    AcknowledgeAgentOutputSeen: {
      session_id: sessionId,
      agent_id: agentId,
    },
  }
}

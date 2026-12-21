// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What an agent's state looks like to a person, derived from the activity the
// kernel reports. Whether a finished turn was seen is kernel-managed state
// (AcknowledgeAgentOutputSeen), so this module only reads it.

export interface AgentActivity {
  error?: boolean
  failed?: boolean
  working?: boolean
  /** The kernel's "done, not yet seen" mark. */
  doneUnread?: boolean
  /** The kernel's "has armed waits or events" mark: the agent will be woken without anyone asking. */
  waiting?: boolean
}

/** `unreachable`: the agent's kernel cannot be reached, so what it last said of the agent is not known to be true. The agent may well still be working; only this view of it is lost. */
export type AgentStatus = "error" | "working" | "unread" | "waiting" | "idle" | "unreachable"

// The kernel never reports waiting and doneUnread together for one agent.
export function agentStatusState(activity: AgentActivity = {}): AgentStatus {
  if (activity.error || activity.failed) return "error"
  if (activity.working) return "working"
  if (activity.doneUnread) return "unread"
  if (activity.waiting) return "waiting"
  return "idle"
}

/** A Room's status is its busiest agent's: working, then unread completion, then waiting, then idle. */
export function roomActivityState(activities: Iterable<AgentActivity>): Exclude<AgentStatus, "error" | "unreachable"> {
  let unread = false
  let waiting = false
  for (const activity of activities) {
    if (activity.working) return "working"
    if (activity.doneUnread) unread = true
    else if (activity.waiting) waiting = true
  }
  return unread ? "unread" : waiting ? "waiting" : "idle"
}

/** An agent of a kernel that cannot be reached shows unreachable (no state, no spinner) whatever it last reported; when the kernel is back it shows what the kernel then says. */
export const agentStatusOnKernel = <Status extends AgentStatus>(status: Status, kernelOffline: boolean): Status | "unreachable" => kernelOffline ? "unreachable" : status

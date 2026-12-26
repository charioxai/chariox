// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {
  createNotificationAgentTrigger,
  notificationInventory,
  type AgentRef,
  type Navigator,
  type NotificationSource,
} from "@chariox/terminal-domain"

type KernelRequester = Pick<Navigator, "requestKernel">

/** Reads the Room's notification trigger sources through the data plane. */
export async function loadAgentNotificationSources(
  navigator: KernelRequester,
  agent: Pick<AgentRef, "kernelId" | "sessionId">,
): Promise<readonly NotificationSource[]> {
  return (await notificationInventory(value => navigator.requestKernel(agent.kernelId, value), agent.sessionId)).sources
}

/** Creates a notification trigger for an agent through the data plane. */
export async function createAgentNotificationTrigger(
  navigator: KernelRequester,
  agent: AgentRef,
  source: NotificationSource,
): Promise<void> {
  const response = await navigator.requestKernel(
    agent.kernelId,
    createNotificationAgentTrigger(agent.sessionId, agent.agentId, source.source),
  )
  if (!response.AgentTriggerCreated) {
    throw Error("The machine did not create the notification trigger. Refresh and try again.")
  }
}

/** Sends an agent trigger query through the data plane. */
export function askAgentTrigger(
  navigator: KernelRequester,
  agent: Pick<AgentRef, "kernelId">,
  request: Record<string, unknown>,
): Promise<Record<string, unknown>> {
  return navigator.requestKernel(agent.kernelId, request)
}

/** Creates an HTTP or schedule trigger for an agent through the data plane. */
export async function createAgentTrigger(
  navigator: KernelRequester,
  agent: Pick<AgentRef, "kernelId">,
  request: Record<string, unknown>,
): Promise<void> {
  if (!(await navigator.requestKernel(agent.kernelId, request)).AgentTriggerCreated) {
    throw Error("The machine did not create the trigger. Refresh and try again.")
  }
}

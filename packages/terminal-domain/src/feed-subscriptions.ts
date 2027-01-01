// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { attachWorkflowNotificationRequest, createAgentNotificationTriggerRequest, listWorkflowNotificationsRequest } from "@chariox/kernel-client/notifications"
import { listWorkflowPublicationsRequest } from "@chariox/kernel-transport/workflow-requests"
import type { OutlineKernel } from "./navigator/outline.js"
import type { KernelId, KernelRequest } from "./platform/kernel-link.js"
import { records, record } from "./room/room-state.js"

export interface FeedRecipient {
  readonly kernel: KernelId
  readonly room: string
  readonly kind: "assistant" | "agent" | "workflow"
  readonly id: string
  readonly name: string
}

type FeedMachine = Pick<OutlineKernel, "connectivity">

export function feedDeliveryLink(project: FeedMachine, recipient: FeedMachine | undefined) {
  const link = recipient?.connectivity
  return project.connectivity.state === "connected" && link?.state === "connected" ? link : null
}

type Send = (kernel: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

/** Resolve on the receiver so the kernel checks ownership and visibility before the first event. */
export async function subscribeToUpdates(send: Send, machine: KernelId, project: string, recipient: FeedRecipient, securityOnly: boolean, protocol: number | null): Promise<void> {
  const { kernel, room, id } = recipient
  const listing = await send(kernel, listWorkflowNotificationsRequest(room))
  const sources = records(record(listing.WorkflowNotifications)?.sources).filter(item =>
    item.kind === "feed" && item.exit_node_id === "software_updates" && item.kernel_id === machine && item.workflow_id === project)
  const source = sources[0]
  if (sources.length !== 1 || source?.available !== true || typeof source.source_id !== "string" || !source.source_id) {
    throw new Error("The recipient cannot see this project’s updates. Connect both machines and try again.")
  }
  const options = securityOnly ? [{ name: "security", value: true }] : []
  if (recipient.kind === "workflow") {
    const reply = await send(kernel, listWorkflowPublicationsRequest(room))
    const endpoints = records(record(reply.WorkflowPublicationsListed)?.publications).filter(item =>
      item.workflow_id === id && item.enabled === true && item.kind === "event_based")
    const publication = endpoints[0]?.id
    if (endpoints.length !== 1 || typeof publication !== "string" || !publication) {
      throw new Error("Choose a workflow with one enabled notification trigger.")
    }
    const result = await send(kernel, attachWorkflowNotificationRequest(room, source.source_id, publication, { protocol, values: options }))
    if (!result.WorkflowNotificationAttached) throw new Error("The workflow did not confirm the subscription. Check Subscriptions.")
    return
  }
  const result = await send(kernel, createAgentNotificationTriggerRequest({
    sessionId: room, agentId: id, source: { workflow: { source_id: source.source_id } }, options,
  }))
  if (!result.AgentTriggerCreated) throw new Error("The recipient did not confirm the subscription. Check Subscriptions.")
}

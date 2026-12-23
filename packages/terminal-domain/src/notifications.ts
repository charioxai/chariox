// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { listAppInstallationsRequest, listAppAutomationsRequest, disableAppAutomationRequest, createAgentNotificationTriggerRequest, listWorkflowNotificationsRequest, type AgentTriggerNotificationSource, type AppInstallationSummary, type AppAutomationSummary, type WorkflowNotificationSourceSummary, type WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"
import { record, text } from "./room/room-state.js"

export type NotificationSourceRef = AgentTriggerNotificationSource
export interface NotificationSource {
  readonly id: string
  readonly source: NotificationSourceRef
  readonly group: "Apps" | "Workflows"
  readonly name: string
  readonly kernelId: string
  readonly roomId: string
  readonly available: boolean
}
export type NotificationRequest = (request: Record<string, unknown>) => Promise<Record<string, unknown>>
export interface NotificationBinding {
  readonly id: string
  readonly source: NotificationSource
  readonly remove: Record<string, unknown>
}
export interface NotificationInventory {
  readonly sources: readonly NotificationSource[]
  readonly subscriptions: readonly WorkflowNotificationSubscription[]
  readonly automations: readonly { readonly installationId: string; readonly row: AppAutomationSummary }[]
}
function reply(response: Record<string, unknown>, name: string): Record<string, unknown> {
  const value = record(response[name])
  if (!value) throw Error(`The machine did not return ${name}. Refresh and try again.`)
  return value
}

/** Both pickers read kernel-owned sources; App events retain the App automation path. */
export async function notificationInventory(send: NotificationRequest, roomId: string, includeAutomations = false): Promise<NotificationInventory> {
  const workflows = reply(await send(listWorkflowNotificationsRequest(roomId)), "WorkflowNotifications")
  const sources: NotificationSource[] = (workflows.sources as WorkflowNotificationSourceSummary[]).filter(row => row.kind !== "owner_action").map(row => ({ id: text(row.source_id), source: { workflow: { source_id: text(row.source_id) } }, group: "Workflows", name: row.display_name, kernelId: text(row.kernel_id), roomId: text(row.session_id), available: row.available === true }))
  const automations: { installationId: string; row: AppAutomationSummary }[] = []
  let after: string | null = null
  do {
    const page = reply(await send(listAppInstallationsRequest({ sessionId: roomId, ...(after ? { after } : {}), limit: 100 })), "AppInstallationsListed")
    for (const installation of (page.installations as AppInstallationSummary[])) {
      const installationId = text(installation.installation_id)
      for (const event of (installation.events ?? [])) sources.push({ id: `app:${installationId}/${text(event.name)}`, source: { app: { installation_id: installationId, event_name: text(event.name) } }, group: "Apps", name: `${text(installation.app_id)} · ${text(event.label) || text(event.name)}`, kernelId: "", roomId, available: installation.active_release !== null && installation.admission_paused !== true })
      if (includeAutomations) {
        const response = reply(await send(listAppAutomationsRequest(installationId, roomId)), "AppAutomations")
        for (const row of response.automations as AppAutomationSummary[]) {
          automations.push({ installationId, row })
          const eventName = text(row.event_name), id = `app:${installationId}/${eventName}`
          // An updated release can remove an event while its broken binding still needs removal.
          if (row.status !== "disabled" && !sources.some(source => source.id === id)) sources.push({ id, source: { app: { installation_id: installationId, event_name: eventName } }, group: "Apps", name: `${text(installation.app_id)} · ${eventName}`, kernelId: "", roomId, available: false })
        }
      }
    }
    after = text(page.next_cursor) || null
  } while (after)
  return { sources, subscriptions: workflows.subscriptions as WorkflowNotificationSubscription[], automations }
}

export function endpointNotificationBindings(inventory: NotificationInventory, roomId: string, workflowId: string, endpointId: string, publications: readonly { readonly id: string; readonly workflow_id?: string | null }[]): NotificationBinding[] {
  const sourceById = new Map(inventory.sources.map(source => [source.id, source]))
  const bindings: NotificationBinding[] = []
  for (const row of inventory.subscriptions) {
    if (row.target_kind !== "workflow_endpoint" || row.session_id !== roomId || row.workflow_id !== workflowId || row.endpoint_id !== endpointId) continue
    const id = text(row.subscription_id), sourceId = text(row.source_id)
    const source = sourceById.get(sourceId) ?? { id: sourceId, source: { workflow: { source_id: sourceId } }, group: "Workflows" as const, name: sourceId, kernelId: text(row.source_kernel_id), roomId: "", available: false }
    bindings.push({ id, source: { ...source, available: source.available && row.source_available !== false }, remove: { DetachWorkflowNotification: { session_id: roomId, subscription_id: id } } })
  }
  for (const { installationId, row } of inventory.automations) {
    if (row.target_kind !== "workflow_endpoint" || row.session_id !== roomId || row.endpoint_id !== endpointId || row.status === "disabled" || !publications.some(publication => publication.id === row.publication_id && publication.workflow_id === workflowId)) continue
    const source = sourceById.get(`app:${installationId}/${text(row.event_name)}`)
    if (source) bindings.push({ id: text(row.automation_id), source, remove: disableAppAutomationRequest(installationId, row.automation_id, row.revision, roomId) })
  }
  return bindings
}

export function createNotificationAgentTrigger(roomId: string, agentId: string, source: NotificationSourceRef) {
  return createAgentNotificationTriggerRequest({ sessionId: roomId, agentId, source })
}

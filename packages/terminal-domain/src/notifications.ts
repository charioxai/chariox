// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { listAppInstallationsRequest, listAppAutomationsRequest, disableAppAutomationRequest, createAgentNotificationTriggerRequest, listWorkflowNotificationsRequest, type AgentTriggerNotificationSource, type AppInstallationSummary, type AppAutomationSummary, type WorkflowNotificationSourceSummary, type WorkflowNotificationSubscription } from "@chariox/kernel-client/notifications"
import { record, text } from "./room/room-state.js"

/** Canonical group order; Feeds will prepend here when the Feeds change lands (no empty heading shown). */
export const NOTIFICATION_SOURCE_GROUPS = ["Apps", "Workflows", "Machines"] as const
export type NotificationSourceGroup = (typeof NOTIFICATION_SOURCE_GROUPS)[number] | "Feeds"
export type NotificationSourceKind =
  | "app"
  | "app_event"
  | "workflow_exit"
  | "workflow_run"
  | "watcher"
  | "device"
  | "person_cards"
  | "kernel_presence"
  | "feed"

export type NotificationSourceRef = AgentTriggerNotificationSource
export interface NotificationSource {
  readonly id: string
  readonly source: NotificationSourceRef
  readonly kind: NotificationSourceKind
  readonly group: NotificationSourceGroup
  readonly name: string
  readonly appName?: string
  readonly eventLabel?: string
  readonly icon?: string
  readonly kernelId: string
  readonly kernelName?: string
  readonly roomId: string
  readonly roomTitle?: string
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
  readonly boundSources?: readonly NotificationSource[]
  readonly subscriptions: readonly WorkflowNotificationSubscription[]
  readonly automations: readonly { readonly installationId: string; readonly row: AppAutomationSummary }[]
}
function reply(response: Record<string, unknown>, name: string): Record<string, unknown> {
  const value = record(response[name])
  if (!value) throw Error(`The machine did not return ${name}. Refresh and try again.`)
  return value
}

const MACHINE_KINDS = new Set<string>(["device", "person_cards", "kernel_presence"])
const MACHINE_KIND_ORDER: Readonly<Record<string, number>> = { device: 0, person_cards: 1, kernel_presence: 2 }

function splitAppDisplay(displayName: string): { readonly appName?: string; readonly eventLabel?: string } {
  const sep = displayName.indexOf(" · ")
  if (sep <= 0) return {}
  return { appName: displayName.slice(0, sep), eventLabel: displayName.slice(sep + 3) }
}

/** Both pickers read kernel-owned sources; App events retain the App automation path. */
export async function notificationInventory(send: NotificationRequest, roomId: string, includeAutomations = false): Promise<NotificationInventory> {
  const workflows = reply(await send(listWorkflowNotificationsRequest(roomId)), "WorkflowNotifications")
  const workflowRows = (workflows.sources as WorkflowNotificationSourceSummary[]) ?? []
  const subscriptions = (workflows.subscriptions as WorkflowNotificationSubscription[]) ?? []
  const localSubscribedSources = new Set<string>()
  for (const sub of subscriptions) {
    const sourceId = text(sub.source_id)
    const targetKernelId = text(sub.target_kernel_id)
    if (sourceId && targetKernelId) {
      localSubscribedSources.add(`${targetKernelId}\0${sourceId}`)
    }
  }
  const appSources: NotificationSource[] = []
  const workflowSources: NotificationSource[] = []
  const boundWorkflowSources: NotificationSource[] = []
  const machineSources: NotificationSource[] = []
  const installedKeys = new Set<string>()
  const automations: { installationId: string; row: AppAutomationSummary }[] = []

  let after: string | null = null
  do {
    const page = reply(await send(listAppInstallationsRequest({ sessionId: roomId, ...(after ? { after } : {}), limit: 100 })), "AppInstallationsListed")
    for (const installation of (page.installations as AppInstallationSummary[])) {
      const installationId = text(installation.installation_id)
      const appName = text(installation.display_name) || text(installation.app_id)
      const icon = text(installation.icon) || text(installation.active_release?.icon) || undefined
      for (const event of (installation.events ?? [])) {
        const eventName = text(event.name)
        const eventLabel = text(event.label) || eventName
        installedKeys.add(`${installationId}/${eventName}`)
        appSources.push({
          id: `app:${installationId}/${eventName}`,
          source: { app: { installation_id: installationId, event_name: eventName } },
          kind: "app",
          group: "Apps",
          name: `${appName} · ${eventLabel}`,
          appName,
          eventLabel,
          ...(icon ? { icon } : {}),
          kernelId: "",
          roomId,
          available: installation.active_release !== null && installation.admission_paused !== true,
        })
      }
      if (includeAutomations) {
        const response = reply(await send(listAppAutomationsRequest(installationId, roomId)), "AppAutomations")
        for (const row of response.automations as AppAutomationSummary[]) {
          automations.push({ installationId, row })
          const eventName = text(row.event_name), id = `app:${installationId}/${eventName}`
          // An updated release can remove an event while its broken binding still needs removal.
          if (row.status !== "disabled" && !appSources.some(source => source.id === id)) {
            appSources.push({
              id,
              source: { app: { installation_id: installationId, event_name: eventName } },
              kind: "app",
              group: "Apps",
              name: `${appName} · ${eventName}`,
              appName,
              eventLabel: eventName,
              ...(icon ? { icon } : {}),
              kernelId: "",
              roomId,
              available: false,
            })
          }
        }
      }
    }
    after = text(page.next_cursor) || null
  } while (after)

  for (const row of workflowRows) {
    const kind = row.kind as string
    // Keep feed rows hidden until the Feeds change lands.
    if (kind === "owner_action" || kind === "feed") continue
    const sourceId = text(row.source_id)
    const kernelId = text(row.kernel_id)
    const kernelName = text(row.machine_name) || undefined
    const sessionId = text(row.session_id)
    const roomTitle = text(row.room_title) || undefined
    const available = row.available === true
    if (kind === "app_event") {
      if (installedKeys.has(`${sessionId}/${text(row.exit_node_id)}`)) continue
      const parts = splitAppDisplay(row.display_name)
      const icon = text(row.icon) || undefined
      appSources.push({
        id: sourceId,
        source: { workflow: { source_id: sourceId } },
        kind: "app_event",
        group: "Apps",
        name: row.display_name,
        ...parts,
        ...(icon ? { icon } : {}),
        kernelId,
        ...(kernelName ? { kernelName } : {}),
        roomId: sessionId,
        available,
      })
      continue
    }
    if (MACHINE_KINDS.has(kind)) {
      machineSources.push({
        id: sourceId,
        source: { workflow: { source_id: sourceId } },
        kind: kind as NotificationSourceKind,
        group: "Machines",
        name: row.display_name,
        kernelId,
        ...(kernelName ? { kernelName } : {}),
        roomId: sessionId,
        available,
      })
      continue
    }
    const entry: NotificationSource = {
      id: sourceId,
      source: { workflow: { source_id: sourceId } },
      kind: kind as NotificationSourceKind,
      group: "Workflows",
      name: row.display_name,
      kernelId,
      ...(kernelName ? { kernelName } : {}),
      roomId: sessionId,
      ...(roomTitle ? { roomTitle } : {}),
      available,
    }
    if (
      !available
      && (kind === "workflow_exit" || kind === "workflow_run")
      && localSubscribedSources.has(`${kernelId}\0${sourceId}`)
    ) {
      boundWorkflowSources.push(entry)
    } else {
      workflowSources.push(entry)
    }
  }

  appSources.sort((a, b) => Number(b.available) - Number(a.available))
  workflowSources.sort((a, b) => Number(b.available) - Number(a.available))
  const machineOnline = new Map<string, boolean>()
  for (const row of machineSources) {
    if (row.available) machineOnline.set(row.kernelId, true)
    else if (!machineOnline.has(row.kernelId)) machineOnline.set(row.kernelId, false)
  }
  machineSources.sort((a, b) => {
    const onlineDiff = Number(machineOnline.get(b.kernelId) === true) - Number(machineOnline.get(a.kernelId) === true)
    if (onlineDiff !== 0) return onlineDiff
    if (a.kernelId === b.kernelId) return (MACHINE_KIND_ORDER[a.kind] ?? 3) - (MACHINE_KIND_ORDER[b.kind] ?? 3)
    return 0
  })

  return {
    sources: [...appSources, ...workflowSources, ...machineSources],
    ...(boundWorkflowSources.length > 0 ? { boundSources: boundWorkflowSources } : {}),
    subscriptions,
    automations,
  }
}

export function endpointNotificationBindings(inventory: NotificationInventory, roomId: string, workflowId: string, endpointId: string, publications: readonly { readonly id: string; readonly workflow_id?: string | null }[]): NotificationBinding[] {
  const sourceById = new Map([...(inventory.boundSources ?? []), ...inventory.sources].map(source => [source.id, source]))
  const bindings: NotificationBinding[] = []
  for (const row of inventory.subscriptions) {
    if (row.target_kind !== "workflow_endpoint" || row.session_id !== roomId || row.workflow_id !== workflowId || row.endpoint_id !== endpointId) continue
    const id = text(row.subscription_id), sourceId = text(row.source_id)
    const source = sourceById.get(sourceId) ?? { id: sourceId, source: { workflow: { source_id: sourceId } }, kind: "workflow_exit" as const, group: "Workflows" as const, name: "Removed workflow", kernelId: text(row.source_kernel_id), roomId: "", available: false }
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

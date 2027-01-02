// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { memo, useEffect, useRef, useState } from "react"
import { endpointNotificationBindings, notificationInventory, readRecordField, type NotificationInventory, type NotificationSource } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { NotificationSourceMenu } from "../notification-source-menu.js"
import { reportUiError } from "../ui-error.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowOperations } from "../data/workflow-operations.js"

export const EndpointNotifications = memo(function EndpointNotifications({ session, workflow, endpoint, queueRef, controller, run, sourceLocation }: { readonly session: RuntimeSessionSummary; readonly workflow: RuntimeWorkflowSummary; readonly endpoint: RuntimeWorkflowEndpointSummary; readonly sourceLocation?: (source: NotificationSource) => string; readonly queueRef: string | null; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }) {
  const ops = workflowOperations(controller, session.id)
  const [inventory, setInventory] = useState<NotificationInventory | null>(null)
  const [open, setOpen] = useState(false), add = useRef<HTMLButtonElement>(null)
  const load = async () => { const value = await notificationInventory(value => controller.query(value), session.id, true); setInventory(value); return value.sources }
  useEffect(() => { let live = true; void notificationInventory(value => controller.query(value), session.id, true).then(value => { if (live) { setInventory(value) } }, error => { if (live) reportUiError("workflow.notification-bindings", error) }); return () => { live = false } }, [controller, session.id, workflow.id, endpoint.id])
  const bindings = inventory ? endpointNotificationBindings(inventory, session.id, workflow.id, endpoint.id, session.workflow_publications ?? []) : []
  const choose = async (source: NotificationSource) => {
    let publicationId = session.workflow_publications?.find(row => row.workflow_id === workflow.id && row.endpoint_id === endpoint.id && row.kind === "event_based" && row.queue_ref === queueRef)?.id
    if (!publicationId) {
      const response = await ops.createPublication(workflow.id, endpoint.id, { kind: "event_based", queueRef, expectedWorkflowRevision: workflow.revision ?? 0, operationKey: crypto.randomUUID() })
      const created = readRecordField(readRecordField(response, "WorkflowPublicationCreated"), "publication")
      if (typeof created?.id !== "string") throw Error("The machine did not create the notification trigger. Refresh and try again.")
      publicationId = created.id
    }
    if ("workflow" in source.source) await ops.attachWorkflowNotification(source.source.workflow.source_id, publicationId)
    else await ops.configureAppAutomation(source.source.app.installation_id, source.source.app.event_name, publicationId)
    await load()
  }
  const place = (source: NotificationSource) => sourceLocation ? sourceLocation(source) : source.roomId === session.id ? session.alias || session.id : [source.roomId, source.kernelId].filter(Boolean).join(" · ")
  return <section className="workflow-settings-section" aria-label="Subscribed to"><header>Subscribed to</header><div className="notification-list">{bindings.map(binding => <div key={binding.id} className="notification-list-row"><span className="notification-list-name" data-tooltip={binding.source.name} data-tooltip-overflow="">{binding.source.name}</span><span className="notification-source-location">{binding.source.available ? place(binding.source) : "offline"}</span><ActionControl action="workflow.notification"><ToolbarButton className="nav-row-trailing-action" label={`Remove ${binding.source.name}`} onClick={() => run(async () => { await ops.removeNotificationBinding(binding.remove); await load() })}><Icon name="close" /></ToolbarButton></ActionControl></div>)}</div>
    <div className="workflow-node-field-actions"><ActionControl action="workflow.notification"><ActionButton ref={add} kind="secondary" onClick={() => setOpen(!open)}>Add</ActionButton></ActionControl></div>
    {open && add.current ? <NotificationSourceMenu anchor={add.current} load={load} choose={choose} close={() => setOpen(false)} label={place} /> : null}
  </section>
})

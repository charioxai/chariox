// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState } from "react"
import { createWorkflowPublicationRequest, endpointNotificationBindings, notificationInventory, readRecordField, type NotificationInventory, type NotificationSource } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { NotificationSourceMenu } from "../notification-source-menu.js"
import { reportUiError } from "../ui-error.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "../data/workflow-session.js"

export const EndpointNotifications = memo(function EndpointNotifications({ session, workflow, endpoint, queueRef, controller, run, sourceLocation }: { readonly session: RuntimeSessionSummary; readonly workflow: RuntimeWorkflowSummary; readonly endpoint: RuntimeWorkflowEndpointSummary; readonly sourceLocation?: (source: NotificationSource) => string; readonly queueRef: string | null; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }) {
  const [inventory, setInventory] = useState<NotificationInventory | null>(null)
  const [open, setOpen] = useState(false), add = useRef<HTMLButtonElement>(null)
  const load = async () => { const value = await notificationInventory(value => controller.query(value), session.id, true); setInventory(value); return value.sources }
  useEffect(() => { let live = true; void notificationInventory(value => controller.query(value), session.id, true).then(value => { if (live) { setInventory(value) } }, error => { if (live) reportUiError("workflow.notification-bindings", error) }); return () => { live = false } }, [controller, session.id, workflow.id, endpoint.id])
  const bindings = inventory ? endpointNotificationBindings(inventory, session.id, workflow.id, endpoint.id, session.workflow_publications ?? []) : []
  const choose = async (source: NotificationSource) => {
    let publicationId = session.workflow_publications?.find(row => row.workflow_id === workflow.id && row.endpoint_id === endpoint.id && row.kind === "event_based" && row.queue_ref === queueRef)?.id
    if (!publicationId) {
      const response = await controller.request(createWorkflowPublicationRequest(session.id, workflow.id, endpoint.id, { kind: "event_based", queueRef, expectedWorkflowRevision: workflow.revision ?? 0, operationKey: crypto.randomUUID() }))
      const created = readRecordField(readRecordField(response, "WorkflowPublicationCreated"), "publication")
      if (typeof created?.id !== "string") throw Error("The machine did not create the notification trigger. Refresh and try again.")
      publicationId = created.id
    }
    if ("workflow" in source.source) await controller.request({ AttachWorkflowNotification: { session_id: session.id, source_id: source.source.workflow.source_id, publication_ref: publicationId } })
    else await controller.request({ ConfigureAppAutomation: { installation_id: source.source.app.installation_id, automation_id: `notification-${crypto.randomUUID()}`, expected_revision: 0, event_name: source.source.app.event_name, session_id: session.id, publication_ref: publicationId, queue_ref: null, scheduled: false } })
    await load()
  }
  const place = (source: NotificationSource) => sourceLocation ? sourceLocation(source) : source.roomId === session.id ? session.alias || session.id : [source.roomId, source.kernelId].filter(Boolean).join(" · ")
  return <section className="workflow-settings-section" aria-label="Subscribed to"><header>Subscribed to</header><div className="notification-list">{bindings.map(binding => <div key={binding.id} className="notification-list-row"><span className="notification-list-name" data-tooltip={binding.source.name} data-tooltip-overflow="">{binding.source.name}</span><span className="notification-source-location">{binding.source.available ? place(binding.source) : "offline"}</span><ActionControl action="workflow.notification"><button type="button" className="nav-row-trailing-action" aria-label={`Remove ${binding.source.name}`} onClick={() => run(async () => { await controller.request(binding.remove); await load() })}><Icon name="close" /></button></ActionControl></div>)}</div>
    <div className="workflow-node-field-actions"><ActionControl action="workflow.notification"><button ref={add} type="button" className="button-secondary" onClick={() => setOpen(!open)}>Add</button></ActionControl></div>
    {open && add.current ? <NotificationSourceMenu anchor={add.current} load={load} choose={choose} close={() => setOpen(false)} label={place} /> : null}
  </section>
})

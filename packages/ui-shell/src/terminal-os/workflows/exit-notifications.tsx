// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { Switch } from "../../design-system/Switch.js"
import { listWorkflowNotificationsRequest } from "@chariox/kernel-client/notifications"
import { memo, useEffect, useState } from "react"
import { readRecordField, readRecordArrayField, type NotificationRequest } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary } from "@chariox/kernel-transport/runtime-types"
import { reportBackgroundReadError } from "../ui-error.js"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"

export const ExitNotifications = memo(function ExitNotifications({ session, kernelId, workflowId, nodeId, registerSource, query, run, listenerLocation }: { readonly session: RuntimeSessionSummary; readonly kernelId: string; readonly workflowId: string; readonly nodeId: string; readonly listenerLocation?: (row: Record<string, unknown>) => string; readonly registerSource: (enabled: boolean) => Promise<Record<string, unknown>>; readonly query: NotificationRequest; readonly run: (action: () => Promise<unknown>) => void }) {
  const [source, setSource] = useState<Record<string, unknown> | null | undefined>(undefined), [listeners, setListeners] = useState<readonly Record<string, unknown>[]>([])
  const [pending, setPending] = useState<boolean | null>(null)
  const load = async () => {
    const response = await query(listWorkflowNotificationsRequest(session.id))
    const payload = readRecordField(response, "WorkflowNotifications")
    if (!payload || !Array.isArray(payload.listeners)) throw Error("The machine did not return this exit's notifications. Refresh and try again.")
    const current = readRecordArrayField(payload, "sources").find(row => row.kernel_id === kernelId && row.session_id === session.id && row.workflow_id === workflowId && row.exit_node_id === nodeId) ?? null
    return { source: current, listeners: readRecordArrayField(payload, "listeners").filter(row => row.source_id === current?.source_id) }
  }
  useEffect(() => { let live = true; void load().then(value => { if (live) { setSource(value.source); setListeners(value.listeners) } }, error => { if (live) reportBackgroundReadError("workflow.notifications", error) }); return () => { live = false } }, [session, kernelId, workflowId, nodeId])
  const toggle = () => {
    if (source === undefined || pending !== null) return
    const enabled = !source
    setPending(enabled)
    run(async () => {
      try {
        const response = await registerSource(enabled)
        if (!readRecordField(response, "WorkflowNotificationSourceRegistered")) throw Error("The machine did not change this exit's notification switch. Refresh and try again.")
        const value = await load(); setSource(value.source); setListeners(value.listeners)
      } finally { setPending(null) }
    })
  }
  // An outside agent's follow carries no workflow and no agent, only its grant id.
  const name = (row: Record<string, unknown>) => row.target_kind === "outside_agent" ? "Outside agent" : row.target_kind === "agent" ? session.agents?.find(agent => agent.id === row.agent_id)?.alias || String(row.agent_id) : session.workflows?.find(workflow => workflow.id === row.workflow_id)?.alias || String(row.workflow_id)
  return <>
    <div className="notification-exit-switch"><label><Switch checked={pending ?? Boolean(source)} disabled={source === undefined || pending !== null} aria-busy={source === undefined || pending !== null} onChange={toggle} /><span>Generate a notification when the workflow finishes</span></label><ActionControl action="workflow.notification"><ActionButton kind="ghost" compact aria-label="About workflow notifications" data-tooltip-placement="bottom" data-tooltip-align="end" data-tooltip="Other workflows and agents can subscribe to the event when this workflow emits it"><Icon name="info" /></ActionButton></ActionControl></div>
    {source ? <section className="workflow-settings-section" aria-label="Listeners"><header>Listeners</header><div className="notification-list">{listeners.map(row => <div key={String(row.subscription_id)} className="notification-list-row"><span className="notification-list-name">{name(row)}</span><span className="notification-source-location">{listenerLocation ? listenerLocation(row) : row.session_id === session.id ? "This room" : [row.session_id, row.target_kernel_id].join(" · ")}</span></div>)}</div></section> : null}
  </>
})

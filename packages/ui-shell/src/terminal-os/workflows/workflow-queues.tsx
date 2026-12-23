// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import { clearWorkflowPromptQueueRequest, createWorkflowPromptQueueRequest, removeWorkflowPromptQueueRequest, updateWorkflowPromptQueueRequest } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowPromptQueueDefinition } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "../data/workflow-session.js"

type Action = (action: () => Promise<unknown>) => void
const priorityValue = (value: string) => value.trim() !== "" && Number.isInteger(Number(value)) && Number(value) >= -2147483648 && Number(value) <= 2147483647

export const WorkflowQueues = memo(function WorkflowQueues({ session, workflowId, controller, run }: { readonly session: RuntimeSessionSummary; readonly workflowId: string; readonly controller: WorkflowSession; readonly run: Action }) {
  const [alias, setAlias] = useState("")
  const [priority, setPriority] = useState("0")
  const [busy, setBusy] = useState(false)
  const queues = session.workflow_prompt_queues?.filter(queue => queue.workflow_id === workflowId) ?? []
  const queueAliasById = new Map<string, string>()
  for (const queue of queues) {
    const id = queue.id
    if (!queueAliasById.has(id)) queueAliasById.set(id, queue.alias || id)
  }
  const prompts = session.workflow_queued_prompts?.filter(prompt => prompt.workflow_id === workflowId && prompt.status?.toLowerCase() === "queued") ?? []
  const perform: Action = action => run(async () => { setBusy(true); try { await action() } finally { setBusy(false) } })
  return <>
    <section className="workflow-settings-section" aria-label="Queues">
      <header><span>Queues</span><ActionControl action="workflow.queue"><button type="button" className="button-secondary button-compact" disabled={busy} onClick={() => perform(() => controller.refresh())}><Icon name="history" /><span>Refresh</span></button></ActionControl></header>
      <div className="workflow-queue-create">
        <input className="ui-input ui-input-compact" value={alias} aria-label="New queue alias" placeholder="Queue alias" disabled={busy} onChange={event => setAlias(event.target.value)} />
        <input className="ui-input ui-input-compact" value={priority} aria-label="New queue priority" type="number" step="1" disabled={busy} onChange={event => setPriority(event.target.value)} />
        <ActionControl action="workflow.queue"><button type="button" className="button-inverted button-compact" disabled={busy || !alias.trim() || !priorityValue(priority)} onClick={() => perform(async () => { await controller.request(createWorkflowPromptQueueRequest(session.id, workflowId, alias.trim(), Number(priority))); setAlias("") })}><Icon name="plus" /><span>Add</span></button></ActionControl>
      </div>
      <div className="workflow-queue-list">{queues.map(queue => <QueueRow key={queue.id} queue={queue} disabled={busy} request={request => perform(() => controller.request(request))} sessionId={session.id} workflowId={workflowId} />)}</div>
    </section>
    <section className="workflow-settings-section workflow-queued-prompts"><header><span>Queued prompts</span></header>{prompts.length ? prompts.map(prompt => <article key={prompt.id}><span>{prompt.prompt}</span><small>{(prompt.queue_id ? queueAliasById.get(prompt.queue_id) : undefined) || prompt.queue_id}</small></article>) : <p className="workflow-settings-muted">No queued prompts</p>}</section>
  </>
})

const QueueRow = memo(function QueueRow({ queue, sessionId, workflowId, request, disabled }: { readonly queue: RuntimeWorkflowPromptQueueDefinition; readonly sessionId: string; readonly workflowId: string; readonly request: (request: Record<string, unknown>) => void; readonly disabled: boolean }) {
  const [alias, setAlias] = useState(queue.alias ?? queue.id)
  const [priority, setPriority] = useState(String(queue.priority ?? 0))
  useEffect(() => { setAlias(queue.alias ?? queue.id); setPriority(String(queue.priority ?? 0)) }, [queue.id, queue.alias, queue.priority])
  const name = queue.alias ?? queue.id
  return <article className="workflow-queue-row" data-workflow-queue={queue.id}>
    <div className="workflow-queue-fields">
      <input className="ui-input ui-input-compact" value={alias} aria-label={`Alias for ${name} queue`} disabled={disabled} onChange={event => setAlias(event.target.value)} />
      <input className="ui-input ui-input-compact" value={priority} aria-label={`Priority for ${name} queue`} type="number" step="1" disabled={disabled} onChange={event => setPriority(event.target.value)} />
    </div>
    <div className="workflow-queue-controls">
      <label className="workflow-inspector-check"><input type="checkbox" aria-label={`Enable ${name} queue`} checked={queue.enabled !== false} disabled={disabled} onChange={event => request(updateWorkflowPromptQueueRequest(sessionId, workflowId, queue.id, { enabled: event.target.checked }))} /><span>Enabled</span></label>
      <span>
        <ActionControl action="workflow.queue"><button type="button" className="button-inverted button-compact" disabled={disabled || !alias.trim() || !priorityValue(priority)} onClick={() => request(updateWorkflowPromptQueueRequest(sessionId, workflowId, queue.id, { alias: alias.trim(), priority: Number(priority) }))}>Save</button></ActionControl>
        <ActionControl action="workflow.queue"><button type="button" className="button-secondary button-compact" disabled={disabled} onClick={() => request(clearWorkflowPromptQueueRequest(sessionId, workflowId, queue.id))}>Clear</button></ActionControl>
        {queue.id !== "default" && queue.alias !== "default" ? <ActionControl action="workflow.queue"><button type="button" className="button-danger button-compact" disabled={disabled} aria-label={`Delete ${name} queue`} onClick={() => request(removeWorkflowPromptQueueRequest(sessionId, workflowId, queue.id))}><Icon name="trash" /></button></ActionControl> : null}
      </span>
    </div>
  </article>
})

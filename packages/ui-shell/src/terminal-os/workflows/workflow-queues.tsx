// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import type { RuntimeSessionSummary, RuntimeWorkflowPromptQueueDefinition } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { isAdding, queuesAfter, useWorkflowQueueActions, type WorkflowQueueActions } from "../data/use-workflow-queue-actions.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "../data/workflow-session.js"

const priorityValue = (value: string) => value.trim() !== "" && Number.isInteger(Number(value)) && Number(value) >= -2147483648 && Number(value) <= 2147483647

export const WorkflowQueues = memo(function WorkflowQueues({ session, workflowId, controller, run }: { readonly session: RuntimeSessionSummary; readonly workflowId: string; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void }) {
  const [alias, setAlias] = useState("")
  const [priority, setPriority] = useState("0")
  const [busy, setBusy] = useState(false)
  const actions = useWorkflowQueueActions(controller, session.id, workflowId)
  const { queues, prompts } = queuesAfter(
    session.workflow_prompt_queues?.filter(queue => queue.workflow_id === workflowId) ?? [],
    session.workflow_queued_prompts?.filter(prompt => prompt.workflow_id === workflowId && prompt.status?.toLowerCase() === "queued") ?? [], actions.changes)
  const queuedIds = new Set(prompts.map(prompt => prompt.queue_id))
  const queueAliasById = new Map<string, string>()
  for (const queue of queues) {
    const id = queue.id
    if (!queueAliasById.has(id)) queueAliasById.set(id, queue.alias || id)
  }
  return <>
    <section className="workflow-settings-section" aria-label="Queues">
      <header><span>Queues</span><ActionControl action="workflow.queue"><button type="button" className="button-secondary button-compact" disabled={busy} onClick={() => run(async () => { setBusy(true); try { await controller.refresh() } finally { setBusy(false) } })}><Icon name="history" /><span>Refresh</span></button></ActionControl></header>
      <div className="workflow-queue-create">
        <input className="ui-input ui-input-compact" value={alias} aria-label="New queue alias" placeholder="Queue alias" onChange={event => setAlias(event.target.value)} />
        <input className="ui-input ui-input-compact" value={priority} aria-label="New queue priority" type="number" step="1" onChange={event => setPriority(event.target.value)} />
        <ActionControl action="workflow.queue"><button type="button" className="button-inverted button-compact" disabled={!alias.trim() || !priorityValue(priority)} onClick={() => { const name = alias.trim(); setAlias(""); void actions.add(name, Number(priority)).then(added => { if (!added) setAlias(now => now || name) }) }}><Icon name="plus" /><span>Add</span></button></ActionControl>
      </div>
      <div className="workflow-queue-list">{queues.map(queue => {
        const id = queue.id
        return <QueueRow key={id} queue={queue} id={id} hasPrompts={queuedIds.has(id)} actions={actions} />
      })}</div>
    </section>
    <section className="workflow-settings-section workflow-queued-prompts"><header><span>Queued prompts</span></header>{prompts.length ? prompts.map(prompt => <article key={prompt.id}><span>{prompt.prompt}</span><small>{(prompt.queue_id ? queueAliasById.get(prompt.queue_id) : undefined) || prompt.queue_id}</small></article>) : <p className="workflow-settings-muted">No queued prompts</p>}</section>
  </>
})

const QueueRow = memo(function QueueRow({ queue, id, hasPrompts, actions }: { readonly queue: RuntimeWorkflowPromptQueueDefinition; readonly id: string; readonly hasPrompts: boolean; readonly actions: WorkflowQueueActions }) {
  const disabled = isAdding(queue)
  const [alias, setAlias] = useState(queue.alias ?? id)
  const [priority, setPriority] = useState(String(queue.priority ?? 0))
  useEffect(() => { setAlias(queue.alias ?? id); setPriority(String(queue.priority ?? 0)) }, [id, queue.alias, queue.priority])
  const name = queue.alias ?? id
  return <article className="workflow-queue-row" data-workflow-queue={id}>
    <div className="workflow-queue-fields">
      <input className="ui-input ui-input-compact" value={alias} aria-label={`Alias for ${name} queue`} disabled={disabled} onChange={event => setAlias(event.target.value)} />
      <input className="ui-input ui-input-compact" value={priority} aria-label={`Priority for ${name} queue`} type="number" step="1" disabled={disabled} onChange={event => setPriority(event.target.value)} />
    </div>
    <div className="workflow-queue-controls">
      <label className="workflow-inspector-check"><input type="checkbox" aria-label={`Enable ${name} queue`} checked={queue.enabled !== false} disabled={disabled} onChange={event => void actions.edit(queue, { enabled: event.target.checked })} /><span>Enabled</span></label>
      <span>
        <ActionControl action="workflow.queue"><button type="button" className="button-inverted button-compact" disabled={disabled || !alias.trim() || !priorityValue(priority)} onClick={() => void actions.edit(queue, { alias: alias.trim(), priority: Number(priority) })}>Save</button></ActionControl>
        <ActionControl action="workflow.queue"><button type="button" className="button-secondary button-compact" disabled={disabled} onClick={() => void actions.clear(queue)}>Clear</button></ActionControl>
        {id !== "default" && queue.alias !== "default" ? <ActionControl action="workflow.queue"><button type="button" className="button-danger button-compact" disabled={disabled} aria-label={`Delete ${name} queue`} onClick={() => void actions.remove(queue, hasPrompts)}><Icon name="trash" /></button></ActionControl> : null}
      </span>
    </div>
  </article>
})

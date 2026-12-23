// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"
import type { RuntimeSessionSummary, RuntimeWorkflowPromptQueueDefinition } from "@chariox/kernel-transport/runtime-types"
import { clearWorkflowPromptQueueRequest, createWorkflowPromptQueueRequest, removeWorkflowPromptQueueRequest, updateWorkflowPromptQueueRequest } from "@chariox/terminal-domain"
import type { WorkflowSession } from "../workflows/workflow-session.js"
import { useOptimisticAction } from "./use-action.js"

type Queue = RuntimeWorkflowPromptQueueDefinition
type Prompt = NonNullable<RuntimeSessionSummary["workflow_queued_prompts"]>[number]
/** What the person changed on one queue and the machine has not confirmed yet. */
interface QueueChange { readonly edit?: Partial<Pick<Queue, "alias" | "priority" | "enabled">>; readonly removed?: true; readonly cleared?: true; readonly added?: Queue }
export type QueueChanges = ReadonlyMap<string, QueueChange>

const addedId = (alias: string) => `adding:${alias}`
/** A queue the machine has not made yet: it has no id to act on. */
export const isAdding = (queue: Queue) => queue.id.startsWith("adding:")

/** The queues and the waiting prompts as they are once the changes took effect. */
export function queuesAfter(queues: readonly Queue[], prompts: readonly Prompt[], changes: QueueChanges): { readonly queues: readonly Queue[]; readonly prompts: readonly Prompt[] } {
  if (changes.size === 0) return { queues, prompts }
  const known = queues.filter(queue => !changes.get(queue.id)?.removed).map(queue => { const edit = changes.get(queue.id)?.edit; return edit ? { ...queue, ...edit } : queue })
  const added = [...changes.values()].flatMap(change => change.added && !queues.some(queue => queue.alias === change.added!.alias) ? [change.added] : [])
  return { queues: [...known, ...added], prompts: prompts.filter(prompt => { const change = prompt.queue_id ? changes.get(prompt.queue_id) : undefined; return !change?.cleared && !change?.removed }) }
}

/** Adds, changes, empties and removes the prompt queues of a workflow. The list shows the result with the press and takes it back, with the reason, when the machine refuses. */
export function useWorkflowQueueActions(controller: WorkflowSession, sessionId: string, workflowId: string) {
  const [changes, setChanges] = useState<QueueChanges>(new Map())
  const end = (id: string) => setChanges(before => { if (!before.has(id)) return before; const next = new Map(before); next.delete(id); return next })
  const { run } = useOptimisticAction<[id: string, change: QueueChange, request: Record<string, unknown>]>("workflow.queue", {
    key: id => id,
    // A newer change of the same queue is shown together with the one still on its way.
    apply: (id, change) => { setChanges(before => new Map(before).set(id, { ...before.get(id), ...change, ...(change.edit ? { edit: { ...before.get(id)?.edit, ...change.edit } } : {}) })); return () => end(id) },
    send: async (_id, _change, request) => { await controller.request(request) },
    onConfirmed: (_result, id) => end(id),
    failureMessage: "Couldn’t change this queue",
  })
  return {
    changes,
    add: (alias: string, priority: number) => run(addedId(alias), { added: { id: addedId(alias), workflow_id: workflowId, alias, priority, enabled: true } as Queue }, createWorkflowPromptQueueRequest(sessionId, workflowId, alias, priority)),
    edit: (queue: Queue, edit: NonNullable<QueueChange["edit"]>) => run(queue.id, { edit }, updateWorkflowPromptQueueRequest(sessionId, workflowId, queue.id, edit)),
    clear: (queue: Queue) => run(queue.id, { cleared: true }, clearWorkflowPromptQueueRequest(sessionId, workflowId, queue.id)),
    remove: (queue: Queue) => run(queue.id, { removed: true }, removeWorkflowPromptQueueRequest(sessionId, workflowId, queue.id)),
  }
}
export type WorkflowQueueActions = ReturnType<typeof useWorkflowQueueActions>

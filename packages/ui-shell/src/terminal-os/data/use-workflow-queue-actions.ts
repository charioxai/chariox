// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useState } from "react"
import type { RuntimeSessionSummary, RuntimeWorkflowPromptQueueDefinition } from "@chariox/kernel-transport/runtime-types"
import { clearWorkflowPromptQueueRequest, createWorkflowPromptQueueRequest, removeWorkflowPromptQueueRequest, updateWorkflowPromptQueueRequest } from "@chariox/terminal-domain"
import type { WorkflowSession } from "../workflows/workflow-session.js"
import { useOptimisticAction } from "./use-action.js"
import { workflowRefusal } from "./workflow-refusals.js"

type Queue = RuntimeWorkflowPromptQueueDefinition
type Prompt = NonNullable<RuntimeSessionSummary["workflow_queued_prompts"]>[number]
/** One change of one queue the machine has not confirmed yet. */
interface QueueChange { readonly id: string; readonly edit?: Partial<Pick<Queue, "alias" | "priority" | "enabled">>; readonly removed?: true; readonly cleared?: true; readonly added?: Queue }
/** By queue and by what is changed: a newer change replaces only an older one of the same thing. */
export type QueueChanges = ReadonlyMap<string, QueueChange>

const addedId = (alias: string) => `adding:${alias}`
/** A queue the machine has not made yet: it has no id to act on. */
export const isAdding = (queue: Queue) => queue.id.startsWith("adding:")

/** The queues and the waiting prompts as they are once the changes took effect. */
export function queuesAfter(queues: readonly Queue[], prompts: readonly Prompt[], changes: QueueChanges): { readonly queues: readonly Queue[]; readonly prompts: readonly Prompt[] } {
  if (changes.size === 0) return { queues, prompts }
  const all = [...changes.values()], of = (id: string | null | undefined) => all.filter(change => change.id === id)
  const known = queues.filter(queue => !of(queue.id).some(change => change.removed)).map(queue => of(queue.id).reduce((shown, { edit }) => edit ? { ...shown, ...edit } : shown, queue))
  // The machine keeps a queue's name in small letters.
  const added = all.flatMap(change => change.added && !queues.some(queue => queue.alias?.toLowerCase() === change.added!.alias?.toLowerCase()) ? [change.added] : [])
  return { queues: [...known, ...added], prompts: prompts.filter(prompt => !of(prompt.queue_id).some(change => change.cleared)) }
}

/** Adds, changes, empties and removes the prompt queues of a workflow. The list shows the result with the press and takes it back, with the reason, when the machine refuses. */
export function useWorkflowQueueActions(controller: WorkflowSession, sessionId: string, workflowId: string) {
  const [changes, setChanges] = useState<QueueChanges>(new Map())
  const end = (key: string) => setChanges(before => { if (!before.has(key)) return before; const next = new Map(before); next.delete(key); return next })
  const { run } = useOptimisticAction<[key: string, change: QueueChange | null, request: Record<string, unknown>]>("workflow.queue", {
    key: key => key,
    apply: (key, change) => { if (change) setChanges(before => { const next = new Map(before); next.delete(key); return next.set(key, change) }); return () => end(key) },
    send: async (_key, _change, request) => { await controller.request(request).catch((error: unknown) => { throw workflowRefusal(error) }) },
    onConfirmed: (_result, key) => end(key),
    failureMessage: "Couldn’t change this queue",
  })
  const part = (id: string, what: "added" | "fields" | "enabled" | "cleared" | "removed") => `${what}:${id}`
  return {
    changes,
    add: (alias: string, priority: number) => { const id = addedId(alias); return run(part(id, "added"), { id, added: { id, workflow_id: workflowId, alias, priority, enabled: true } as Queue }, createWorkflowPromptQueueRequest(sessionId, workflowId, alias, priority)) },
    edit: (queue: Queue, edit: NonNullable<QueueChange["edit"]>) => run(part(queue.id, "enabled" in edit ? "enabled" : "fields"), { id: queue.id, edit }, updateWorkflowPromptQueueRequest(sessionId, workflowId, queue.id, edit)),
    clear: (queue: Queue) => run(part(queue.id, "cleared"), { id: queue.id, cleared: true }, clearWorkflowPromptQueueRequest(sessionId, workflowId, queue.id)),
    /** The machine keeps a queue that has waiting prompts, so such a queue stays until its answer. */
    remove: (queue: Queue, hasPrompts: boolean) => run(part(queue.id, "removed"), hasPrompts ? null : { id: queue.id, removed: true }, removeWorkflowPromptQueueRequest(sessionId, workflowId, queue.id)),
  }
}
export type WorkflowQueueActions = ReturnType<typeof useWorkflowQueueActions>

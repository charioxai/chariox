// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { TextAreaField } from "../../design-system/TextAreaField.js"
import { TextField } from "../../design-system/TextField.js"
import { ServiceSection } from "../service-section.js"
import type { NotificationSource } from "@chariox/terminal-domain"
import { ActionControl } from "../action-control.js"
import { DetailsMenu } from "../details-menu.js"
import { memo, useEffect, useRef, useState } from "react"
import { exactDateTime } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowEdgeSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { EndpointTrigger } from "./endpoint-trigger.js"
import { workflowAlias } from "./workflow-alias.js"
import { useWorkflowCommands } from "./workflow-commands.js"
import { Icon } from "../icon.js"
import { SchemaControl } from "./schema-control.js"
import { workflowNodeDisplayName } from "./workflow-node-name.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowOperations } from "../data/workflow-operations.js"

type Action = (action: () => Promise<unknown>) => void

export const EndpointSettings = memo(function EndpointSettings({ workflow, endpoint, session, roomId, controller, run, sourceLocation, initialQueue, onQueueSelected }: { readonly initialQueue?: string | undefined; readonly onQueueSelected?: ((queueId: string | null) => void) | undefined;  readonly workflow: RuntimeWorkflowSummary; readonly endpoint: RuntimeWorkflowEndpointSummary; readonly session: RuntimeSessionSummary; readonly roomId: string; readonly controller: WorkflowSession; readonly run: Action; readonly sourceLocation?: (source: NotificationSource) => string }) {
  const hostRef = useRef<HTMLDivElement>(null)
  const [alias, setAlias] = useState(endpoint.alias || endpoint.id)
  const [prompt, setPrompt] = useState("")
  const [queue, setQueue] = useState<string | null>(initialQueue ?? null)
  const [confirming, setConfirming] = useState(false)
  useEffect(() => { setAlias(endpoint.alias || endpoint.id) }, [endpoint.alias, endpoint.id])
  const queues = session.workflow_prompt_queues?.filter(queue => queue.workflow_id === workflow.id) ?? []
  const selectedQueue = queue === null ? queues[0]?.id ?? null : queues.find(item => item.id === queue)?.id ?? null
  const queued = session.workflow_queued_prompts?.filter(item => item.workflow_id === workflow.id && item.endpoint_id === endpoint.id) ?? []
  const node = workflow.nodes?.find(node => node.id === endpoint.entry_node_id)
  const nodeLabel = (item: RuntimeWorkflowNodeSummary | null | undefined) => {
    if (!item) return "None"
    const agent = session.agents?.find(candidate => candidate.id === item.agent_id)
    return workflowNodeDisplayName(item, agent?.alias)
  }
  // A select_queue that opened this inspector waits until the queue it asked for is the one shown.
  useEffect(() => { if (initialQueue !== undefined) onQueueSelected?.(selectedQueue) }, [])
  useWorkflowCommands(hostRef, envelope => {
    const cmd = envelope.command
    if (cmd.kind !== "endpoint" || cmd.action !== "select_queue") return
    const wantedEp = cmd.endpoint?.trim().toLowerCase()
    if (wantedEp && endpoint.id !== cmd.endpoint && (endpoint.alias || "").trim().toLowerCase() !== wantedEp) return
    const wantedQueue = cmd.queue?.trim().toLowerCase()
    const matched = queues.find(item => item.id === cmd.queue || (item.alias || "").trim().toLowerCase() === wantedQueue)
    envelope.handled = true
    if (!matched) {
      envelope.code = "queue_not_found"
      envelope.message = `No queue "${cmd.queue ?? ""}" on this workflow.`
      return
    }
    setQueue(matched.id)
    envelope.detail = { endpoint: endpoint.id, queue: matched.id }
  })
  return <div ref={hostRef} className="workflow-settings workflow-endpoint-settings" data-workflow-endpoint-settings>
    <div className="workflow-endpoint-field"><span>Entry node</span><DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{nodeLabel(node)}</span><Icon name="chevron" /></summary><div className="agent-option-choices">{workflow.nodes?.map(item => <ActionControl key={item.id} action="workflow.endpoint"><MenuChoice onClick={() => run(() => controller.design({ kind: "endpoint_update", workflow_id: workflow.id, endpoint_id: endpoint.id, patch: { entry_node_id: item.id } }))}>{nodeLabel(item)}</MenuChoice></ActionControl>)}</div></DetailsMenu></div>
    <label className="workflow-inspector-text"><span>Alias</span><TextField value={alias} onChange={event => setAlias(event.target.value)} /></label><div className="workflow-node-field-actions"><ActionControl action="workflow.endpoint"><ActionButton kind="inverted" onClick={() => run(() => controller.design({ kind: "endpoint_update", workflow_id: workflow.id, endpoint_id: endpoint.id, patch: { alias: alias.trim() ? workflowAlias(alias) : null } }))}>Save alias</ActionButton></ActionControl></div>
    <div className="workflow-endpoint-field"><span>Queue</span><DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{queues.find(item => item.id === selectedQueue)?.alias || "No queue"}</span><Icon name="chevron" /></summary><div className="agent-option-choices">{queues.map(queue => <ActionControl key={queue.id} action="workflow.endpoint"><MenuChoice onClick={() => setQueue(queue.id)}>{queue.alias}</MenuChoice></ActionControl>)}</div></DetailsMenu></div>
    <ServiceSection label="Queued messages"><section className="workflow-settings-section workflow-endpoint-queued"><header><span>Queued messages</span><span className="workflow-settings-muted">{queued.length}</span></header>{queued.length ? queued.map(item => <article key={item.id} className="workflow-endpoint-record"><header><span>{item.source}</span><span className="workflow-settings-muted">{item.status}</span></header><p>{item.prompt}</p>{item.created_at_ms != null ? <time className="workflow-settings-muted">{exactDateTime(item.created_at_ms)}</time> : null}</article>) : <p className="workflow-settings-muted">No queued messages</p>}</section></ServiceSection>
    <label className="workflow-inspector-text"><span>Run prompt</span><TextAreaField rows={4} value={prompt} placeholder="Prompt passed to this endpoint" onChange={event => setPrompt(event.target.value)} /></label>
    <div className="workflow-node-field-actions"><ActionControl action="workflow.run"><ActionButton kind="inverted" aria-label="Run from entry point" disabled={!prompt.trim() || !node || !selectedQueue} onClick={() => run(() => workflowOperations(controller, roomId).invokeEndpoint(workflow.id, endpoint.id, prompt, selectedQueue))}><Icon name="play" /></ActionButton></ActionControl></div>
    <ServiceSection label="Trigger"><EndpointTrigger session={session} workflow={workflow} endpoint={endpoint} queueRef={selectedQueue} controller={controller} run={run} sourceLocation={sourceLocation} /></ServiceSection>
    <div className="workflow-node-delete">{confirming ? <><p>Delete this entry point? The connected agent stays in the workflow.</p><div className="workflow-node-field-actions"><ActionControl action="workflow.endpoint"><ActionButton kind="secondary" onClick={() => setConfirming(false)}>Cancel</ActionButton></ActionControl><ActionControl action="workflow.endpoint"><ActionButton kind="danger" data-solid="true" data-danger="true" onClick={() => run(async () => { await controller.design({ kind: "endpoint_remove", workflow_id: workflow.id, endpoint_id: endpoint.id }) })}>Delete endpoint</ActionButton></ActionControl></div></> : <ActionControl action="workflow.endpoint"><ActionButton kind="danger" data-danger="true" onClick={() => setConfirming(true)}><Icon name="trash" /><span>Delete endpoint</span></ActionButton></ActionControl>}</div>
  </div>
})

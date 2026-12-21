// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ServiceSection } from "../service-section.js"
import type { NotificationSource } from "@chariox/terminal-domain"
import { DetailsMenu } from "../details-menu.js"
import { useEffect, useState } from "react"
import { invokeWorkflowEndpointRequest } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowEdgeSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { EndpointTrigger, formatEndpointDateTime } from "./endpoint-trigger.js"
import { workflowAlias } from "./workflow-alias.js"
import { Icon } from "../icon.js"
import { SchemaControl } from "./schema-control.js"
import type { WorkflowSession } from "./workflow-session.js"

type Action = (action: () => Promise<unknown>) => void

export function EndpointSettings({ workflow, endpoint, session, roomId, controller, run, sourceLocation }: { readonly workflow: RuntimeWorkflowSummary; readonly endpoint: RuntimeWorkflowEndpointSummary; readonly session: RuntimeSessionSummary; readonly roomId: string; readonly controller: WorkflowSession; readonly run: Action; readonly sourceLocation?: (source: NotificationSource) => string }) {
  const [alias, setAlias] = useState(endpoint.alias || endpoint.id)
  const [prompt, setPrompt] = useState("")
  const [queue, setQueue] = useState<string | null>(null)
  const [confirming, setConfirming] = useState(false)
  useEffect(() => { setAlias(endpoint.alias || endpoint.id) }, [endpoint.alias, endpoint.id])
  const queues = session.workflow_prompt_queues?.filter(queue => queue.workflow_id === workflow.id) ?? []
  const selectedQueue = queue === null ? queues[0]?.id ?? null : queues.find(item => item.id === queue)?.id ?? null
  const queued = session.workflow_queued_prompts?.filter(item => item.workflow_id === workflow.id && item.endpoint_id === endpoint.id) ?? []
  const node = workflow.nodes?.find(node => node.id === endpoint.entry_node_id)
  return <div className="workflow-settings workflow-endpoint-settings" data-workflow-endpoint-settings>
    <div className="workflow-endpoint-field"><span>Entry node</span><DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{node?.public_label || node?.id || "None"}</span><Icon name="chevron" /></summary><div className="agent-option-choices">{workflow.nodes?.map(node => <button key={node.id} type="button" className="agent-option-choice" onClick={() => run(() => controller.design({ kind: "endpoint_update", workflow_id: workflow.id, endpoint_id: endpoint.id, patch: { entry_node_id: node.id } }))}>{node.public_label || node.id} ({node.id})</button>)}</div></DetailsMenu></div>
    <label className="workflow-inspector-text"><span>Alias</span><input className="ui-input" value={alias} onChange={event => setAlias(event.target.value)} /></label><div className="workflow-node-field-actions"><button type="button" className="button-inverted" onClick={() => run(() => controller.design({ kind: "endpoint_update", workflow_id: workflow.id, endpoint_id: endpoint.id, patch: { alias: alias.trim() ? workflowAlias(alias) : null } }))}>Save alias</button></div>
    <div className="workflow-endpoint-field"><span>Queue</span><DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{queues.find(item => item.id === selectedQueue)?.alias || "No queue"}</span><Icon name="chevron" /></summary><div className="agent-option-choices">{queues.map(queue => <button key={queue.id} type="button" className="agent-option-choice" onClick={() => setQueue(queue.id)}>{queue.alias}</button>)}</div></DetailsMenu></div>
    <ServiceSection label="Queued messages"><section className="workflow-settings-section workflow-endpoint-queued"><header><span>Queued messages</span><span className="workflow-settings-muted">{queued.length}</span></header>{queued.length ? queued.map(item => <article key={item.id} className="workflow-endpoint-record"><header><span>{item.source}</span><span className="workflow-settings-muted">{item.status}</span></header><p>{item.prompt}</p>{item.created_at_ms != null ? <time className="workflow-settings-muted">{formatEndpointDateTime(item.created_at_ms)}</time> : null}</article>) : <p className="workflow-settings-muted">No queued messages</p>}</section></ServiceSection>
    <label className="workflow-inspector-text"><span>Run prompt</span><textarea className="ui-textarea" rows={4} value={prompt} placeholder="Prompt passed to this endpoint" onChange={event => setPrompt(event.target.value)} /></label>
    <div className="workflow-node-field-actions"><button type="button" className="button-inverted" aria-label="Run from entry point" disabled={!prompt.trim() || !node || !selectedQueue} onClick={() => run(() => controller.request(invokeWorkflowEndpointRequest(roomId, workflow.id, endpoint.id, prompt, selectedQueue)))}><Icon name="play" /></button></div>
    <ServiceSection label="Trigger"><EndpointTrigger session={session} workflow={workflow} endpoint={endpoint} queueRef={selectedQueue} controller={controller} run={run} sourceLocation={sourceLocation} /></ServiceSection>
    <div className="workflow-node-delete">{confirming ? <><p>Delete this entry point? The connected agent stays in the workflow.</p><div className="workflow-node-field-actions"><button type="button" className="button-secondary" onClick={() => setConfirming(false)}>Cancel</button><button type="button" className="button-danger" data-solid="true" data-danger="true" onClick={() => run(async () => { await controller.design({ kind: "endpoint_remove", workflow_id: workflow.id, endpoint_id: endpoint.id }) })}>Delete endpoint</button></div></> : <button type="button" className="button-danger" data-danger="true" onClick={() => setConfirming(true)}><Icon name="trash" /><span>Delete endpoint</span></button>}</div>
  </div>
}

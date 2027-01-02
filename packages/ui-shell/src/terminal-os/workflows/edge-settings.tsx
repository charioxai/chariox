// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { ServiceSection } from "../service-section.js"
import { ActionControl } from "../action-control.js"
import { DetailsMenu } from "../details-menu.js"
import { workflowEdgeHandoffHistory } from "@chariox/terminal-domain/workflows"
import { memo, useState } from "react"
import { invokeWorkflowEndpointRequest } from "@chariox/terminal-domain/workflows"
import type { RuntimeSessionSummary, RuntimeWorkflowEdgeSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { Icon } from "../icon.js"
import { SchemaControl } from "./schema-control.js"
import { workflowNodeDisplayName } from "./workflow-node-name.js"
import type { WorkflowSession } from "../data/workflow-session.js"

type Action = (action: () => Promise<unknown>) => void

export const EdgeSettings = memo(function EdgeSettings({ workflow, edge, session, controller, run }: { readonly workflow: RuntimeWorkflowSummary; readonly edge: RuntimeWorkflowEdgeSummary; readonly session: RuntimeSessionSummary; readonly controller: WorkflowSession; readonly run: Action }) {
  const [confirming, setConfirming] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const label = (id: string | null | undefined) => {
    const node = workflow.nodes?.find(item => item.id === id)
    if (!node) return workflowNodeDisplayName({ id }, null, id || "")
    const agent = session.agents?.find(item => item.id === node.agent_id)
    return workflowNodeDisplayName(node, agent?.alias)
  }
  const messages = workflowEdgeHandoffHistory(session, workflow, edge.id).records
  return <div className="workflow-settings workflow-edge-settings" data-workflow-edge-settings>
    <dl className="workflow-node-parameters" aria-label="Edge details"><dt>From</dt><dd>{label(edge.from_node_id)}</dd><dt>To</dt><dd>{label(edge.to_node_id)}</dd></dl>
    <ServiceSection label="Handoff schema"><SchemaControl notify={setNotice} workflow={workflow} label="Handoff schema" assigned={edge.handoff_schema_ref} controller={controller} assign={id => controller.design({ kind: "edge_update", workflow_id: workflow.id, edge_id: edge.id, patch: { handoff_schema_ref: id } })} /></ServiceSection>
    <ServiceSection label="Validation policy"><div className="workflow-edge-policy"><span>Validation policy</span><DetailsMenu className="workflow-node-schema-picker"><summary className="button-secondary"><span>{edge.validation_policy === "warn" ? "Warn" : edge.validation_policy === "halt" ? "Halt" : "None"}</span><Icon name="chevron" /></summary><div className="agent-option-choices" role="group" aria-label="Validation policy">{([null, "warn", "halt"] as const).map(policy => <ActionControl key={policy ?? "none"} action="workflow.edge"><button type="button" className="agent-option-choice" aria-pressed={(edge.validation_policy ?? null) === policy} onClick={() => run(() => controller.design({ kind: "edge_update", workflow_id: workflow.id, edge_id: edge.id, patch: { validation_policy: policy } }))}>{policy === "warn" ? "Warn" : policy === "halt" ? "Halt" : "None"}</button></ActionControl>)}</div></DetailsMenu></div></ServiceSection>
    <ServiceSection label="Handoff messages"><section className="workflow-edge-history" aria-label="Handoff messages from the current run"><header><span>Handoff messages</span><span className="workflow-settings-muted">{messages.length ? `${messages.length} ${messages.length === 1 ? "turn" : "turns"} · current run` : "Current run"}</span></header>{messages.length ? messages.map((message, index) => <article key={message.id} className="workflow-edge-turn"><header><span>Turn {message.turn}</span></header><div className="workflow-edge-turn-schema"><span>Schema</span><code>{message.schemaLabel}</code></div><pre tabIndex={0} aria-label={`Turn ${index + 1} handoff payload`}>{message.payload}{message.warning ? `\n${message.warning}` : ""}</pre></article>) : <p className="workflow-settings-muted">No handoff messages in the current run.</p>}</section></ServiceSection>
    <div className="workflow-node-delete">{confirming ? <><p>Remove this edge? Both connected nodes and their agents stay in the workflow.</p><div className="workflow-node-field-actions"><ActionControl action="workflow.edge"><ActionButton kind="secondary" onClick={() => setConfirming(false)}>Cancel</ActionButton></ActionControl><ActionControl action="workflow.edge"><ActionButton kind="danger" data-solid="true" data-danger="true" onClick={() => run(async () => { await controller.design({ kind: "edge_remove", workflow_id: workflow.id, edge_id: edge.id }) })}>Remove edge</ActionButton></ActionControl></div></> : <ActionControl action="workflow.edge"><ActionButton kind="danger" data-danger="true" onClick={() => setConfirming(true)}><Icon name="trash" /><span>Remove edge</span></ActionButton></ActionControl>}</div>
    <p className="workflow-settings-notice" role="status" hidden={!notice}>{notice}</p>
  </div>
})

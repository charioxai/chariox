// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { ServiceSection } from "../service-section.js"
import { ExitNotifications } from "./exit-notifications.js"
import { workflowRunFinalOutputForExit } from "@chariox/terminal-domain/workflows"
import { memo, useState } from "react"
import { invokeWorkflowEndpointRequest } from "@chariox/terminal-domain/workflows"
import type { RuntimeSessionSummary, RuntimeWorkflowEdgeSummary, RuntimeWorkflowEndpointSummary, RuntimeWorkflowNodeSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { SchemaControl } from "./schema-control.js"
import { workflowNodeDisplayName } from "./workflow-node-name.js"
import type { WorkflowSession } from "../data/workflow-session.js"
import { workflowOperations } from "../data/workflow-operations.js"

type Action = (action: () => Promise<unknown>) => void

export const ExitSettings = memo(function ExitSettings({ workflow, node, session, kernelId, controller, run, listenerLocation }: { readonly workflow: RuntimeWorkflowSummary; readonly node: RuntimeWorkflowNodeSummary; readonly session: RuntimeSessionSummary; readonly kernelId: string; readonly controller: WorkflowSession; readonly run: Action; readonly listenerLocation?: (row: Record<string, unknown>) => string }) {
  const [confirming, setConfirming] = useState(false)
  const [notice, setNotice] = useState<string | null>(null)
  const nodeAgent = session.agents?.find(candidate => candidate.id === node.agent_id)
  const output = [...(session.workflow_runs ?? [])].filter(run => run.workflow_id === workflow.id && workflowRunFinalOutputForExit(run, node.id) !== null).sort((a, b) => (b.created_at_ms ?? 0) - (a.created_at_ms ?? 0))[0]?.final_output
  return <div className="workflow-settings workflow-exit-settings">
    <dl className="workflow-node-parameters" aria-label="Exit details"><dt>Alias</dt><dd>exit-{(workflow.nodes?.indexOf(node) ?? 0) + 1}</dd><dt>Node</dt><dd>{workflowNodeDisplayName(node, nodeAgent?.alias)}</dd><dt>Schema scope</dt><dd>Workflow final output</dd></dl>
    <ServiceSection label="Final output schema"><SchemaControl notify={setNotice} workflow={workflow} label="Final output schema" assigned={workflow.run_output_schema_ref} controller={controller} assign={id => controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch: { run_output_schema_ref: id } })} /></ServiceSection>
    <ServiceSection label="Listeners"><ExitNotifications key={`${kernelId}:${session.id}:${workflow.id}:${node.id}`} session={session} kernelId={kernelId} workflowId={workflow.id} nodeId={node.id} registerSource={enabled => workflowOperations(controller, session.id).registerNotificationSource(workflow.id, node.id, enabled)} query={value => controller.query(value)} run={run} listenerLocation={listenerLocation} /></ServiceSection>
    <ServiceSection label="Last final output"><section className="workflow-exit-output" aria-label="Last final output"><header>Last final output</header><pre>{output === undefined ? "" : JSON.stringify(output, null, 2)}</pre></section></ServiceSection>
    <div className="workflow-node-delete">{confirming ? <><p>Delete this exit point? The node and agent stay in the workflow. This turns off "Can complete workflow run" for this node.</p><div className="workflow-node-field-actions"><ActionControl action="workflow.node"><ActionButton kind="secondary" onClick={() => setConfirming(false)}>Cancel</ActionButton></ActionControl><ActionControl action="workflow.node"><ActionButton kind="danger" data-solid="true" data-danger="true" onClick={() => run(async () => { await controller.design({ kind: "node_update", workflow_id: workflow.id, node_id: node.id, patch: { can_complete_workflow_run: false } }) })}>Delete exit</ActionButton></ActionControl></div></> : <ActionControl action="workflow.node"><ActionButton kind="danger" data-danger="true" onClick={() => setConfirming(true)}><Icon name="trash" /><span>Delete exit</span></ActionButton></ActionControl>}</div>
    <p className="workflow-settings-notice" role="status" hidden={!notice}>{notice}</p>
  </div>
})

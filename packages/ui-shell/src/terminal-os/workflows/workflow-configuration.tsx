// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ActionButton } from "../../design-system/ActionButton.js"
import { Checkbox } from "../../design-system/Checkbox.js"
import { TextAreaField } from "../../design-system/TextAreaField.js"
import { ServiceSection } from "../service-section.js"
import { memo, useCallback, useEffect, useMemo, useState, useSyncExternalStore } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { ActionControl } from "../action-control.js"
import { ResponsibleSection } from "./responsible-section.js"
import { WorkflowQueues } from "./workflow-queues.js"
import { workflowTriggerItems, publicationTraceEvents, formatPublicationName, formatEndpointContext } from "../../workflow-trigger-projection.js"
import type { WorkflowInspectorTab } from "./workflow-commands.js"
import type { WorkflowSession } from "../data/workflow-session.js"

export const WorkflowConfiguration = memo(function WorkflowConfiguration({ controller, navigator, kernelId, roomId, workflow, run, requestedTab }: { readonly controller: WorkflowSession; readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly workflow: RuntimeWorkflowSummary; readonly run: (action: () => Promise<unknown>) => void; readonly requestedTab?: { readonly id: number; readonly tab: WorkflowInspectorTab } | null }) {
  const [prompt, setPrompt] = useState(workflow.prompt ?? "")
  const [tab, setTab] = useState<string>(() => requestedTab?.tab ?? "configuration")
  const getSession = useCallback(() => controller.state.get().session, [controller])
  const session = useSyncExternalStore(controller.state.subscribe, getSession)
  useEffect(() => { setPrompt(workflow.prompt ?? "") }, [workflow.prompt])
  useEffect(() => { if (requestedTab) setTab(requestedTab.tab) }, [requestedTab?.id])
  const publications = useMemo(
    () => (tab === "traces" && session ? workflowTriggerItems([session]).filter(item => item.publication.workflow_id === workflow.id) : []),
    [tab, session, workflow.id],
  )
  return <div className="workflow-settings">
    <nav className="workflow-settings-tabs" role="tablist" aria-label="Workflow inspector views">{[["configuration", "Configuration"], ["traces", "Workflow traces"]].map(([id, label]) => <ActionControl key={id} action="workflow.inspect"><button type="button" role="tab" className={tab === id ? "active" : ""} aria-selected={tab === id} onClick={() => setTab(id!)}><span>{label}</span></button></ActionControl>)}</nav>
    {tab === "configuration" ? <div role="tabpanel" aria-label="Configuration">
    <dl className="workflow-settings-stats">{[["Nodes", workflow.nodes?.length ?? 0], ["Edges", workflow.edges?.length ?? 0], ["Endpoints", workflow.endpoints?.length ?? 0]].map(([label, count]) => <div key={label}><dt>{label}</dt><dd>{count}</dd></div>)}</dl>
    <ResponsibleSection navigator={navigator} controller={controller} workflow={workflow} kernelId={kernelId} roomId={roomId} />
    <label className="workflow-inspector-check"><Checkbox checked={workflow.flush_agent_context_before_run !== false} onChange={event => { const checked = event.target.checked; run(() => controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch: { flush_agent_context_before_run: checked } })) }} /><span>Flush agent context before run</span></label>
    <section className="workflow-settings-prompt"><label className="workflow-inspector-text"><span>Workflow-level prompt</span><TextAreaField rows={5} placeholder="Optional instructions shared across all nodes in the workflow" value={prompt} onChange={event => setPrompt(event.target.value)} /></label><ActionControl action="workflow.configure"><ActionButton kind="inverted" disabled={prompt === (workflow.prompt ?? "")} onClick={() => run(() => controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch: { prompt } }))}>Save prompt</ActionButton></ActionControl></section>
    {session ? <ServiceSection label="Queues"><WorkflowQueues session={session} workflowId={workflow.id} controller={controller} run={run} /></ServiceSection> : null}
    </div> : <section className="workflow-settings-section workflow-public-traces" role="tabpanel" aria-label="Workflow traces"><header><span>Endpoint-visible activity</span><small>{publications.length} {publications.length === 1 ? "publication" : "publications"}</small></header>
      {publications.length ? publications.map(item => { const traces = publicationTraceEvents(item); return <article key={item.publication.id} className="workflow-publication" data-publication={item.publication.id}><header><span>{formatPublicationName(item.publication)}</span><small>{formatEndpointContext(item)}</small></header>{traces.length ? traces.map(trace => <pre key={trace.id}>{trace.detail}</pre>) : <p className="workflow-settings-muted">No public traces are configured for this publication.</p>}</article> }) : <p className="workflow-settings-muted">No public traces yet. Publish an endpoint to see what its callers can observe.</p>}
    </section>}
  </div>
})

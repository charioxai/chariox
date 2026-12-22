// SPDX-License-Identifier: AGPL-3.0-only
import { notificationSourcePlace } from "../notification-source-menu.js"
import { useMenuKeys } from "../use-choice-menu.js"
import { reportUiError } from "../ui-error.js"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "../deferred-chunk.js"
import { Overlay } from "../overlay.js"
import { ServiceInspector, ServicePage } from "../service-inspector.js"
import { formatLocaleTime } from "../locale-format.js"
import { useCompact } from "../use-compact.js"
import { memo, useCallback, useEffect, useMemo, useRef, useState, type ComponentProps } from "react"
import type { KernelId, Navigator, RoomSession, WorkflowPromptNode } from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import { isKernelAwayMessage, cancelWorkflowRunRequest, invokeWorkflowEndpointRequest, pauseWorkflowRunRequest, resumeWorkflowRunRequest } from "@chariox/terminal-domain"
import { isTerminalWorkflowRunStatus, resolveActiveWorkflowRun } from "../../react/workflows/workflow-model.js"
import { Icon } from "../icon.js"
import { RoomExtensions } from "../room-extensions.js"
import { useStore } from "../use-store.js"
import { projectWorkflowGraph } from "./workflow-graph.js"
import { WorkflowMemberPicker } from "./workflow-member-picker.js"
import { WorkflowFlow, type Inspector } from "./workflow-flow.js"
import { WorkflowConfiguration } from "./workflow-configuration.js"
import { WorkflowSurface } from "./workflow-surfaces.js"
import { workflowLogs } from "./workflow-logs.js"
import { NodeSettings } from "./node-settings.js"
import { EdgeSettings } from "./edge-settings.js"
import { EndpointSettings } from "./endpoint-settings.js"
import { ExitSettings } from "./exit-settings.js"
import { type WorkflowSession } from "./workflow-session.js"
import type { WorkflowViewports } from "./workflow-viewports.js"

import { workflowWorkbenchStyles as baseWorkflowWorkbenchStyles } from "./workflow-workbench-styles.js"
import { workflowRunCardStyles } from "./workflow-run-card-styles.js"
export const workflowWorkbenchStyles = `${baseWorkflowWorkbenchStyles}\n${workflowRunCardStyles}`

const workflowPhonePicker = deferredChunk("workflow-phone-picker.load", () => import("./workflow-phone-picker.js"))
type WorkflowPhonePickerProps = ComponentProps<typeof import("./workflow-phone-picker.js")["default"]>

const DeferredWorkflowPhonePicker = memo(function DeferredWorkflowPhonePicker(props: WorkflowPhonePickerProps) {
  const state = useDeferredChunk(workflowPhonePicker)
  if (state === "loading") return null
  if (state === "failed") return <Overlay label="Select by name" className="overview-sheet" onClose={props.close}><ChunkLoadFailed message="Workflow picker did not load." autoFocus /></Overlay>
  return <state.default {...props} />
})

export interface WorkflowActions {
  readonly workflow: (id: string) => void
  readonly node: (id: string | null) => void
  readonly openWorkflow: (id: string, title: string) => void
  /** Shows another surface (Canvas, Runs, Live, Code) of the window's workflow. */
  readonly surface: (surface: string) => void
}

const WorkflowWorkbench = memo(function WorkflowWorkbench({ controller, navigator, kernelId, roomId, tab, room, deskActive, actions, create, creatingWorkflow = false, viewports }: {
  readonly create?: () => void; readonly creatingWorkflow?: boolean
  readonly controller: WorkflowSession; readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly tab: WindowTab
  readonly room: RoomSession; readonly deskActive: boolean; readonly actions: WorkflowActions
  readonly viewports: WorkflowViewports
}) {
  const state = useStore(controller.state)
  const roomState = useStore(room.state)
  const workflows = state.session?.workflows ?? []
  const creating = tab.kind === "workflow" && state.creatingWorkflow?.workflow.id === tab.workflowId ? state.creatingWorkflow : null
  const workflow = workflows.find(workflow => workflow.id === tab.workflowId)
    ?? (tab.kind === "workflow" && state.closingWorkflow?.id === tab.workflowId ? state.closingWorkflow : null)
    ?? creating?.workflow
    ?? (typeof tab.workflowId === "string" ? null : workflows[0])
  const phone = useCompact()
  const [picking, setPicking] = useState(false)
  const [inspector, setInspector] = useState<Inspector>(null)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const inspect = useCallback((next: Inspector) => {
    // Keep an unfinished edit with its graph selection until a different target is picked.
    if (!phone || next) setInspector(next)
    setInspectorOpen(next !== null)
  }, [phone])
  const [promptNodes, setPromptNodes] = useState<readonly WorkflowPromptNode[]>([])
  const promptTargetRef = useRef<string | null>(null)
  const [canvasReady, setCanvasReady] = useState(false)
  const [logs, setLogs] = useState(false)
  const [adding, setAdding] = useState<HTMLElement | null>(null)
  const surface = typeof tab.workflowSurface === "string" ? tab.workflowSurface : "canvas"
  const setSurface = actions.surface
  const [viewMenuOpen, setViewMenuOpen] = useState(false)
  const viewMenu = useRef<HTMLDivElement>(null)
  const viewOptions = [["canvas", "Canvas"], ["runs", "Runs"], ["live", "Live"], ["code", "Code"]] as const
  useMenuKeys(viewMenuOpen ? viewMenu.current?.querySelector<HTMLElement>(".workflow-view-overflow-trigger") ?? null : null, viewMenu, () => setViewMenuOpen(false))
  const selectedId = typeof tab.selectedNodeId === "string" ? tab.selectedNodeId : null
  const select = useCallback((id: string | null) => actions.node(id), [actions.node])
  const run = (action: () => Promise<unknown>) => { void Promise.resolve().then(action).catch(error => reportUiError("workflow.edit", error)) }
  useEffect(() => { if (deskActive && workflow && workflow.id !== tab.workflowId) actions.workflow(workflow.id) }, [deskActive, workflow?.id, tab.workflowId, actions.workflow])
  useEffect(() => {
    let current = true
    const targetKey = workflow && !creating ? `${kernelId}:${roomId}:${workflow.id}` : null
    // Only clear prompt nodes when switching to another workflow (or creating); keep them across revision refreshes of the same workflow.
    if (promptTargetRef.current !== targetKey) {
      promptTargetRef.current = targetKey
      setPromptNodes([])
    }
    if (workflow && !creating) {
      const read = () => navigator.prompts.workflowNodes({ kernelId, sessionId: roomId }, workflow.id)
      const load = async () => {
        try { return await read() }
        catch (error) {
          // A Room read already in flight can predate the acknowledged design.
          if (!(error instanceof Error) || error.message !== "This Workflow is no longer in the Room." || !controller.state.get().session?.workflows?.some(candidate => candidate.id === workflow.id)) throw error
          await controller.refresh()
          if (!current) return []
          if (!controller.state.get().session?.workflows?.some(candidate => candidate.id === workflow.id)) throw error
          return read()
        }
      }
      void load().then(nodes => { if (current) setPromptNodes(nodes) }).catch(error => { if (current && !isKernelAwayMessage(error instanceof Error ? error.message : String(error))) reportUiError("workflow.nodes", error) })
    }
    return () => { current = false }
  }, [controller, navigator, kernelId, roomId, workflow?.id, workflow?.revision, creating !== null])
  useEffect(() => { inspect(null); setAdding(null); setCanvasReady(false) }, [workflow?.id])
  useEffect(() => {
    if (!inspector || !workflow) return
    const exists = inspector.type === "workflow" || (inspector.type === "node" || inspector.type === "node_extensions") && workflow.nodes?.some(node => node.id === inspector.id) || inspector.type === "edge" && workflow.edges?.some(edge => edge.id === inspector.id) || inspector.type === "endpoint" && workflow.endpoints?.some(endpoint => `endpoint:${endpoint.id}` === inspector.id) || inspector.type === "exit" && workflow.nodes?.some(node => `exit:${node.id}` === inspector.id && node.can_complete_workflow_run)
    if (!exists) setInspector(null)
  }, [workflow, inspector])
  useEffect(() => { if (state.error && !isKernelAwayMessage(state.error)) reportUiError("workflow.session", state.error) }, [state.error])
  useEffect(() => { if (state.phase === "ready" && tab.workflowId && !workflow) reportUiError("workflow.missing", tab.workflowId) }, [state.phase, tab.workflowId, workflow?.id])
  useEffect(() => { if (deskActive && workflow && selectedId && !workflow.nodes?.some(node => node.id === selectedId)) select(null) }, [deskActive, workflow, selectedId, select])
  const graph = useMemo(() => state.session && workflow ? projectWorkflowGraph(state.session, workflow, promptNodes, selectedId, inspector?.type === "node_extensions" ? inspector.id : null, new Set(roomState.agents.filter(agent => agent.status === "working").map(agent => agent.id))) : { nodes: [], edges: [] }, [state.session, workflow, promptNodes, selectedId, inspector, roomState.agents])
  const recovery = state.bridgeLoadFailed ? <div className="workflow-settings"><ChunkLoadFailed message="This Workflow did not load." /></div> : null
  if (!workflow || !state.session) return <div className="workflow-stage workflow-stage-empty" aria-label="Empty workflow canvas">
    {recovery}
    {state.phase === "ready" && state.session && workflows.length === 0 && create ? <button type="button" className="desktop-tile desktop-new-room-tile" disabled={creatingWorkflow} onClick={create}>
      <span className="desktop-icon-bubble desktop-add-icon"><Icon name="plus" /></span>
      <span className="desktop-tile-caption"><strong>Create Workflow</strong></span>
    </button> : null}
  </div>
  const session = state.session
  const node = workflow.nodes?.find(node => node.id === inspector?.id)
  const agent = session.agents?.find(agent => agent.id === node?.agent_id)
  const workflowRuns = [...(session.workflow_runs?.filter(run => run.workflow_id === workflow.id) ?? [])].sort((a, b) => (b.created_at_ms ?? 0) - (a.created_at_ms ?? 0))
  const outputLogs = workflowLogs(session, workflow, state.kernelLogs ?? [])
  const latestRun = resolveActiveWorkflowRun(workflow.id, workflowRuns)
  // As in the classic controls, an unselected workflow copy must not be guessed.
  const unfinished = workflowRuns.filter(run => !isTerminalWorkflowRunStatus(run.status))
  const owned = unfinished.filter(run => !run.created_before_ownership_tracking)
  const pauseTarget = owned.length === 1 ? owned[0] : null
  const stopTarget = unfinished.length === 1 ? unfinished[0] : null
  const pauseReason = owned.length > 1 ? "Choose a workflow copy before pausing or resuming" : !pauseTarget ? "No active workflow run" : undefined
  const pausePaused = pauseTarget?.status?.toLowerCase() === "paused"
  const stopReason = unfinished.length > 1 ? "Choose a workflow copy before stopping" : !stopTarget ? "No active workflow run" : undefined
  const status = latestRun?.status?.toLowerCase() === "paused" ? "paused" : latestRun ? "running" : "idle"
  const endpoint = workflow.endpoints?.[0]
  const inspectorTitle = inspector?.type === "node_extensions" ? ["Node extensions", `for ${agent?.alias || agent?.id || "Agent"}`] : inspector?.type === "node" ? ["Node", `${node?.public_label || node?.id || ""} (${node?.id || ""})`] : inspector?.type === "workflow" ? ["Workflow", workflow.alias || workflow.id] : inspector?.type === "edge" ? ["Edge", inspector.id] : inspector?.type === "endpoint" ? ["Entry point", inspector.id.slice("endpoint:".length)] : ["Exit", inspector?.id.slice("exit:".length)]
  const workflowReady = surface !== "canvas" || graph.nodes.length === 0 || canvasReady
  return <><div className="workflow-workbench" data-workflow-workbench={workflow.id} data-workflow-ready={workflowReady}>
    <header className="workflow-command-bar">
      <nav className="workflow-view-tabs" aria-label="Workflow views">{viewOptions.map(([id, title]) => <button type="button" key={id} className={surface === id ? "active" : ""} data-phone-section={id} aria-current={surface === id || undefined} aria-pressed={surface === id} onClick={() => { setSurface(id); setViewMenuOpen(false) }}>{title}</button>)}</nav>
      <div ref={viewMenu} className="workflow-view-overflow">
        <button type="button" className={`workflow-view-overflow-trigger${viewMenuOpen ? " active" : ""}`} aria-label="Workflow views" aria-haspopup="menu" aria-expanded={viewMenuOpen} onClick={() => setViewMenuOpen(value => !value)}><Icon name="plus" /></button>
        <div className="provider-menu workflow-view-menu" aria-label="Workflow views" role="menu" hidden={!viewMenuOpen}>
          <div className="agent-option-choices">{viewOptions.map(([id, title]) => <button type="button" key={id} className={`agent-option-choice${surface === id ? " selected" : ""}`} role="menuitemradio" aria-checked={surface === id} onClick={() => { setSurface(id); setViewMenuOpen(false) }}><span>{title}</span></button>)}</div>
        </div>
      </div>
      {phone && surface === "canvas" && <button type="button" className="workflow-settings-button" aria-label="Select by name" data-phone-section="pick" onClick={event => { event.currentTarget.focus(); setPicking(true) }}>Select by name</button>}
      <div className="workflow-run-controls"><span className={`workflow-run-status ${status}`}><span />{status === "running" ? "Running" : status === "paused" ? "Paused" : "Idle"}</span>
        <button type="button" aria-label="Run workflow" disabled={!endpoint || unfinished.length > 0 || creating !== null} onClick={() => endpoint && unfinished.length === 0 && !creating && run(() => controller.request(invokeWorkflowEndpointRequest(roomId, workflow.id, endpoint.id)))}><Icon name="play" /></button>
        <button type="button" aria-label={`${pausePaused ? "Resume" : "Pause"} workflow`} disabled={!pauseTarget} title={pauseReason} onClick={() => pauseTarget && run(() => controller.request(pauseTarget.status?.toLowerCase() === "paused" ? resumeWorkflowRunRequest(roomId, pauseTarget.id) : pauseWorkflowRunRequest(roomId, pauseTarget.id)))}><Icon name={pausePaused ? "play" : "pause"} /></button>
        <button type="button" aria-label="Stop workflow" disabled={!stopTarget} title={stopReason} onClick={() => stopTarget && run(() => controller.request(cancelWorkflowRunRequest(roomId, stopTarget.id)))}><Icon name="stop" /></button>
      </div>
    </header>
    <div className="workflow-workbench-content">
      {recovery}
      {surface === "canvas" || phone ? <div className="workflow-canvas-shell" data-has-inspector={inspector && !phone ? "true" : undefined} hidden={surface !== "canvas"}><div className="workflow-stage workflow-react-flow" data-workflow-react-flow={workflow.id}>
        <WorkflowFlow key={workflow.id} viewKey={`${tab.id}:${kernelId}:${roomId}:${workflow.id}`} viewports={viewports} graph={graph} inspect={inspect} select={select} onReady={setCanvasReady} move={patch => run(() => controller.move(workflow.id, patch))} connect={(source, target, sourceSide, targetSide) => run(() => controller.design({ kind: "edge_add", workflow_id: workflow.id, edge: { id: crypto.randomUUID(), from_node_id: source, to_node_id: target, source_side: sourceSide, target_side: targetSide } }))} add={trigger => setAdding(value => value ? null : trigger)} />
        {adding ? <WorkflowMemberPicker trigger={adding} session={session} workflow={workflow} controller={controller} run={run} added={() => setAdding(null)} /> : null}
      </div>{phone && surface === "canvas" && picking && <DeferredWorkflowPhonePicker nodes={graph.nodes} edges={graph.edges} close={() => setPicking(false)} choose={target => {
        select(target.type === "node" ? target.id : null)
        inspect(target)
      }} />}
      {inspector ? <ServiceInspector open={inspectorOpen && surface === "canvas"} className="workflow-inspector workflow-settings-inspector" label={`${inspectorTitle[0]} inspector`} back={() => inspect(null)}>
        <header className="workflow-inspector-head"><span><small>{inspectorTitle[0]}</small><strong data-tooltip={inspectorTitle[1]} data-tooltip-overflow="">{inspectorTitle[1]}</strong></span><button type="button" aria-label="Close inspector" onClick={() => inspect(null)}><Icon name="close" /></button></header>
        <div className="workflow-inspector-body">
          {inspector.type === "node" && node ? <NodeSettings key={`${workflow.id}:${node.id}`} node={node} workflow={workflow} agent={agent} controller={controller} room={room} navigator={navigator} kernelId={kernelId} roomId={roomId} /> : null}
          {inspector.type === "node_extensions" && node?.agent_id ? <RoomExtensions key={node.agent_id} navigator={navigator} kernelId={kernelId} roomId={roomId} agentId={node.agent_id} fixedAgent onChanged={() => { void controller.refresh() }} /> : null}
          {inspector.type === "workflow" ? <WorkflowConfiguration key={workflow.id} controller={controller} navigator={navigator} kernelId={kernelId} roomId={roomId} workflow={workflow} run={run} /> : null}
          {inspector.type === "edge" ? workflow.edges?.filter(edge => edge.id === inspector.id).map(edge => <EdgeSettings key={edge.id} workflow={workflow} edge={edge} session={session} controller={controller} run={run} />) : null}
          {inspector.type === "endpoint" ? workflow.endpoints?.filter(endpoint => endpoint.id === inspector.id.slice("endpoint:".length)).map(endpoint => <EndpointSettings key={endpoint.id} workflow={workflow} endpoint={endpoint} session={session} roomId={roomId} controller={controller} run={run} sourceLocation={source => notificationSourcePlace(navigator, kernelId, source)} />) : null}
          {inspector.type === "exit" ? workflow.nodes?.filter(node => node.id === inspector.id.slice("exit:".length)).map(node => <ExitSettings kernelId={kernelId} key={node.id} workflow={workflow} node={node} session={session} controller={controller} run={run} listenerLocation={row => notificationSourcePlace(navigator, kernelId, { group: "Workflows", kernelId: String(row.target_kernel_id), roomId: String(row.session_id) })} />) : null}
        </div>
      </ServiceInspector> : null}</div> : null}
      {surface !== "canvas" ? <WorkflowSurface markedRun={typeof tab.workflowRunId === "string" ? tab.workflowRunId : null} surface={surface} session={session} workflow={workflow} controller={controller} roomId={roomId} run={run} /> : null}
    </div>
    <footer className={`workflow-console${logs ? " open" : ""}`}><button type="button" className="workflow-console-toggle" data-phone-section="workflow-logs" aria-label="Machine logs" aria-expanded={logs} onClick={() => setLogs(value => !value)}><Icon name="code" /><span>Logs</span><small>{outputLogs.length}</small><span className="workflow-console-chevron">{logs ? "⌄" : "⌃"}</span></button>{logs ? <ServicePage label="Machine logs" back={() => setLogs(false)}><div className="workflow-console-body"><header><span>Machine logs</span><small>inputs / outputs / events</small></header>{outputLogs.map(entry => <div key={entry.id} className="workflow-console-row"><span>{formatLocaleTime(entry.atMs)}</span><span>{entry.event}</span><span>{entry.label}</span><span>{entry.detail}</span></div>)}</div></ServicePage> : null}</footer>
  </div></>
})

export default WorkflowWorkbench

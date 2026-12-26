// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { registerWorkflowNotificationSourceRequest } from "@chariox/kernel-client/notifications"
import { ActionControl } from "../action-control.js"
import { notificationSourcePlace } from "../notification-source-menu.js"
import { useMenuKeys } from "../use-choice-menu.js"
import { reportUiError } from "../ui-error.js"
import { useActionFailureNotice } from "../data/data-context.js"
import { formatRollbackReason } from "../data/use-action.js"
import { workflowRefusal } from "../data/workflow-refusals.js"
import { ChunkLoadFailed } from "../chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "../deferred-chunk.js"
import { Overlay } from "../overlay.js"
import { ServiceInspector, ServicePage } from "../service-inspector.js"
import { formatLocaleTime } from "../locale-format.js"
import { useCompact } from "../use-compact.js"
import { memo, useCallback, useEffect, useMemo, useRef, useState, type ComponentProps } from "react"
import type { KernelId, Navigator, RoomSession, WorkflowDesignNodePatch, WorkflowPromptNode, WorkflowScheduleBuilderMode, WorkflowScheduleIntervalUnit, WorkflowScheduleOverlapPolicy } from "@chariox/terminal-domain"
import type { WindowTab } from "@chariox/terminal-os-model"
import {
  agentDisplayName,
  cancelWorkflowRunRequest,
  clearWorkflowPromptQueueRequest,
  createWorkflowPromptQueueRequest,
  createWorkflowPublicationRequest,
  createWorkflowScheduleRequest,
  defaultPublicationName,
  disableWorkflowPublicationRequest,
  endpointNotificationBindings,
  invokeWorkflowEndpointRequest,
  isKernelAwayMessage,
  notificationInventory,
  parsePublicationAdvanced,
  pauseWorkflowRunRequest,
  previewWorkflowScheduleRequest,
  publicationOptions,
  readRecordField,
  rebuildWorkflowCodeSourceRequest,
  removeWorkflowPromptQueueRequest,
  removeWorkflowScheduleRequest,
  resumeWorkflowRunRequest,
  setWorkflowScheduleEnabledRequest,
  turnOnlyStop,
  updateWorkflowCodeSourceFromWorkflowRequest,
  updateWorkflowPromptQueueRequest,
  workflowScheduleTriggerFromBuilder,
  workflowSchedulesForSession,
} from "@chariox/terminal-domain"
import { isTerminalWorkflowRunStatus, resolveActiveWorkflowRun } from "../../react/workflows/workflow-model.js"
import { parseWorkflowSchemaJsonc } from "../../workflows/schema-jsonc.js"
import { validateWorkflowPayloadDraft7, validateWorkflowSchemaDraft7 } from "../../workflows/workflow-schema-validation.js"
import { Icon } from "../icon.js"
import { RoomExtensions } from "../room-extensions.js"
import { useStore } from "../use-store.js"
import { nextEndpointAlias, workflowAlias } from "./workflow-alias.js"
import { workflowNodeAgentName, workflowNodeDisplayName } from "./workflow-node-name.js"
import { useWorkflowCommands, type WorkflowInspectorTab } from "./workflow-commands.js"
import { projectWorkflowGraph } from "./workflow-graph.js"
import { WorkflowMemberPicker } from "./workflow-member-picker.js"
import { WorkflowFlow, type Inspector } from "./workflow-flow.js"
import { WorkflowConfiguration } from "./workflow-configuration.js"
import { downloadWorkflowCode, WorkflowSurface } from "./workflow-surfaces.js"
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
  const workbenchRef = useRef<HTMLDivElement>(null)
  const [picking, setPicking] = useState(false)
  const [inspector, setInspector] = useState<Inspector>(null)
  // A select_queue for an entry point whose inspector was not showing: the inspector it opens starts on that queue and answers it.
  const [queueRequest, setQueueRequest] = useState<{ readonly endpoint: string; readonly queue: string; readonly done: (shown: string | null) => void } | null>(null)
  const [inspectorOpen, setInspectorOpen] = useState(false)
  const [requestedTab, setRequestedTab] = useState<{ readonly id: number; readonly tab: WorkflowInspectorTab } | null>(null)
  const tabCounter = useRef(0)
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
  const notify = useActionFailureNotice()
  const run = (action: () => Promise<unknown>) => { void Promise.resolve().then(action).catch(error => { reportUiError("workflow.edit", error); notify?.(formatRollbackReason("Couldn’t change this workflow", workflowRefusal(error))) }) }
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
  useWorkflowCommands(workbenchRef, envelope => {
    if (!workflow || !state.session) return
    const liveSession = state.session
    const cmd = envelope.command
    const sameText = (a: string | null | undefined, b: string) => (a ?? "").trim().toLowerCase() === b.trim().toLowerCase()
    const findNode = (wanted: string) => workflow.nodes?.find(item => item.id === wanted) ?? workflow.nodes?.find(item => sameText(item.public_label, wanted))
    const findEdge = (wanted: string) => workflow.edges?.find(item => item.id === wanted)
    const findEndpoint = (wanted: string) => workflow.endpoints?.find(item => item.id === wanted) ?? workflow.endpoints?.find(item => sameText(item.alias, wanted))
    const findQueue = (wanted: string) => {
      const queues = liveSession.workflow_prompt_queues?.filter(item => item.workflow_id === workflow.id) ?? []
      return queues.find(item => item.id === wanted) ?? queues.find(item => sameText(item.alias, wanted))
    }
    const findSchema = (wanted: string) => workflow.schemas?.find(item => item.id === wanted) ?? workflow.schemas?.find(item => sameText(item.alias, wanted))
    const runAsync = (code: string, task: () => Promise<Readonly<Record<string, unknown>>>) => {
      envelope.handled = true
      envelope.pending = task().then(
        detail => { envelope.detail = detail },
        error => { envelope.code = code; envelope.message = error instanceof Error ? error.message : String(error) },
      )
    }
    const failCommand = (code: string, message: string) => { envelope.handled = true; envelope.code = code; envelope.message = message }
    const activeRuns = [...(liveSession.workflow_runs?.filter(item => item.workflow_id === workflow.id) ?? [])].sort((a, b) => (b.created_at_ms ?? 0) - (a.created_at_ms ?? 0))
    const openRuns = activeRuns.filter(item => !isTerminalWorkflowRunStatus(item.status))
    const ownedRuns = openRuns.filter(item => !item.created_before_ownership_tracking)
    switch (cmd.kind) {
      case "surface":
        envelope.handled = true
        setSurface(cmd.surface)
        setViewMenuOpen(false)
        envelope.detail = { workflow: workflow.id, surface: cmd.surface }
        return
      case "logs": {
        envelope.handled = true
        const next = typeof cmd.open === "boolean" ? cmd.open : !logs
        setLogs(next)
        envelope.detail = { workflow: workflow.id, open: next }
        return
      }
      case "inspect": {
        if (cmd.target === "none") {
          envelope.handled = true; select(null); inspect(null); envelope.detail = { workflow: workflow.id, target: "none" }; return
        }
        if (cmd.target === "workflow") {
          envelope.handled = true; select(null); inspect({ type: "workflow", id: "" })
          if (cmd.tab) setRequestedTab({ id: ++tabCounter.current, tab: cmd.tab })
          envelope.detail = { workflow: workflow.id, target: "workflow", ...(cmd.tab ? { tab: cmd.tab } : {}) }; return
        }
        if (cmd.target === "node" || cmd.target === "node_extensions") {
          const targetNode = findNode(cmd.id ?? "")
          if (!targetNode) return failCommand("node_not_found", `No node "${cmd.id ?? ""}" in workflow "${workflow.alias || workflow.id}".`)
          envelope.handled = true; select(targetNode.id); inspect({ type: cmd.target, id: targetNode.id })
          if (cmd.tab) setRequestedTab({ id: ++tabCounter.current, tab: cmd.tab })
          envelope.detail = { workflow: workflow.id, target: cmd.target, id: targetNode.id, ...(cmd.tab ? { tab: cmd.tab } : {}) }; return
        }
        if (cmd.target === "edge") {
          const targetEdge = findEdge(cmd.id ?? "")
          if (!targetEdge) return failCommand("edge_not_found", `No edge "${cmd.id ?? ""}" in workflow "${workflow.alias || workflow.id}".`)
          envelope.handled = true; select(null); inspect({ type: "edge", id: targetEdge.id })
          envelope.detail = { workflow: workflow.id, target: "edge", id: targetEdge.id }; return
        }
        if (cmd.target === "endpoint") {
          const targetEp = findEndpoint(cmd.id ?? "")
          if (!targetEp) return failCommand("endpoint_not_found", `No entry point "${cmd.id ?? ""}" in workflow "${workflow.alias || workflow.id}".`)
          envelope.handled = true; select(null); inspect({ type: "endpoint", id: `endpoint:${targetEp.id}` })
          envelope.detail = { workflow: workflow.id, target: "endpoint", id: targetEp.id }; return
        }
        const exitNode = findNode(cmd.id ?? "")
        if (!exitNode || !exitNode.can_complete_workflow_run) return failCommand("exit_not_found", `No exit "${cmd.id ?? ""}" in workflow "${workflow.alias || workflow.id}".`)
        envelope.handled = true; select(null); inspect({ type: "exit", id: `exit:${exitNode.id}` })
        envelope.detail = { workflow: workflow.id, target: "exit", id: exitNode.id }
        return
      }
      case "run": {
        if (cmd.action === "start") {
          if (creating !== null) return failCommand("workflow_creating", "Workflow is still being created.")
          const ep = cmd.endpoint ? findEndpoint(cmd.endpoint) : workflow.endpoints?.[0]
          if (!ep) return failCommand("endpoint_not_found", cmd.endpoint ? `No entry point "${cmd.endpoint}" in this workflow.` : "This workflow has no entry point to run.")
          if (!cmd.endpoint && !cmd.prompt && openRuns.length > 0) return failCommand("run_already_active", "A workflow run is already active.")
          const queues = liveSession.workflow_prompt_queues?.filter(item => item.workflow_id === workflow.id) ?? []
          const queueId = cmd.queue ? findQueue(cmd.queue)?.id : (cmd.prompt ? queues[0]?.id : undefined)
          if (cmd.queue && !queueId) return failCommand("queue_not_found", `No queue "${cmd.queue}" on this workflow.`)
          return runAsync("workflow_run_failed", async () => {
            await controller.request(invokeWorkflowEndpointRequest(roomId, workflow.id, ep.id, cmd.prompt ?? null, queueId ?? null))
            return { workflow: workflow.id, action: "start", endpoint: ep.id, ...(queueId ? { queue: queueId } : {}) }
          })
        }
        if (cmd.action === "pause" || cmd.action === "resume") {
          const target = cmd.runId ? activeRuns.find(item => item.id === cmd.runId) : (ownedRuns.length === 1 ? ownedRuns[0] : null)
          if (!target) return failCommand("no_active_run", ownedRuns.length > 1 ? "Multiple active runs; provide run_id." : "No active workflow run.")
          const isPaused = target.status?.toLowerCase() === "paused"
          if (cmd.action === "pause" && isPaused) return failCommand("run_already_paused", `Run "${target.id}" is already paused.`)
          if (cmd.action === "resume" && !isPaused) return failCommand("run_not_paused", `Run "${target.id}" is not paused.`)
          return runAsync("workflow_run_failed", async () => {
            await controller.request(cmd.action === "resume" ? resumeWorkflowRunRequest(roomId, target.id) : pauseWorkflowRunRequest(roomId, target.id))
            return { workflow: workflow.id, action: cmd.action, run_id: target.id }
          })
        }
        const target = cmd.runId ? activeRuns.find(item => item.id === cmd.runId) : (openRuns.length === 1 ? openRuns[0] : null)
        if (!target) return failCommand("no_active_run", openRuns.length > 1 ? "Multiple active runs; provide run_id." : "No active workflow run.")
        return runAsync("workflow_run_failed", async () => {
          await controller.request(cancelWorkflowRunRequest(roomId, target.id))
          return { workflow: workflow.id, action: "stop", run_id: target.id }
        })
      }
      case "configure": {
        const patch: { prompt?: string; flush_agent_context_before_run?: boolean } = {}
        if (cmd.prompt !== undefined) patch.prompt = cmd.prompt
        if (cmd.flushAgentContextBeforeRun !== undefined) patch.flush_agent_context_before_run = cmd.flushAgentContextBeforeRun
        return runAsync("workflow_configure_failed", async () => {
          await controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch })
          return { workflow: workflow.id, ...patch }
        })
      }
      case "responsible":
        return runAsync("workflow_responsible_failed", async () => {
          await navigator.workflows.setResponsible({ kernelId, sessionId: roomId }, workflow.id, cmd.target as Parameters<Navigator["workflows"]["setResponsible"]>[2])
          await controller.refresh()
          return { workflow: workflow.id, responsible: cmd.target.kind }
        })
      case "node": {
        if (cmd.action === "add") {
          if (!cmd.agent) {
            return runAsync("workflow_node_failed", async () => {
              await controller.addAgentNode(workflow.id)
              return { workflow: workflow.id, action: "add", created_agent: true }
            })
          }
          const available = liveSession.agents?.filter(item => !workflow.nodes?.some(existing => existing.agent_id === item.id)) ?? []
          const chosen = available.find(item => item.id === cmd.agent) ?? available.find(item => sameText(agentDisplayName(item), cmd.agent!))
          if (!chosen) return failCommand("agent_not_found", `No available Room agent "${cmd.agent}" to add to this workflow.`)
          const nodeId = crypto.randomUUID()
          return runAsync("workflow_node_failed", async () => {
            await controller.design({ kind: "node_add", workflow_id: workflow.id, node: { id: nodeId, agent_id: chosen.id, label: agentDisplayName(chosen) } })
            return { workflow: workflow.id, action: "add", node: nodeId, agent: chosen.id }
          })
        }
        const targetNode = findNode(cmd.node ?? "")
        if (!targetNode) return failCommand("node_not_found", `No node "${cmd.node ?? ""}" in this workflow.`)
        if (cmd.action === "delete") {
          return runAsync("workflow_node_failed", async () => {
            await controller.design({ kind: "node_remove", workflow_id: workflow.id, node_id: targetNode.id })
            return { workflow: workflow.id, action: "delete", node: targetNode.id }
          })
        }
        const patch: WorkflowDesignNodePatch = {
          ...(cmd.label !== undefined ? { label: cmd.label === null ? null : cmd.label.trim() || null } : {}),
          ...(cmd.instructions !== undefined ? { instructions: cmd.instructions === null ? null : cmd.instructions.trim() || null } : {}),
          ...(cmd.maxTurns !== undefined ? { max_turns: cmd.maxTurns } : {}),
          ...(cmd.canCompleteWorkflowRun !== undefined ? { can_complete_workflow_run: cmd.canCompleteWorkflowRun } : {}),
          ...(cmd.canEmitIntermediateRunOutput !== undefined ? { can_emit_intermediate_run_output: cmd.canEmitIntermediateRunOutput } : {}),
          ...(cmd.waitForAllInputs !== undefined ? { wait_for_all_inputs: cmd.waitForAllInputs } : {}),
        }
        return runAsync("workflow_node_failed", async () => {
          await controller.design({ kind: "node_update", workflow_id: workflow.id, node_id: targetNode.id, patch })
          return { workflow: workflow.id, action: "update", node: targetNode.id }
        })
      }
      case "nodeSteer": {
        if (cmd.action === "clear_attachments") return // Handled by open NodeSettings listener
        const targetNode = findNode(cmd.node)
        if (!targetNode) return failCommand("node_not_found", `No node "${cmd.node}" in this workflow.`)
        if (cmd.action === "stop") {
          if (!targetNode.agent_id) return failCommand("agent_not_found", `Node "${targetNode.id}" has no agent.`)
          envelope.handled = true
          navigator.stops.stop({ kernelId, sessionId: roomId, agentId: targetNode.agent_id }, turnOnlyStop)
          envelope.detail = { workflow: workflow.id, node: targetNode.id, action: "stop" }
          return
        }
        return runAsync("workflow_node_steer_failed", async () => {
          await navigator.prompts.submit({ kind: "workflowNode", node: { kernelId, sessionId: roomId, workflowId: workflow.id, nodeId: targetNode.id } }, cmd.prompt ?? "", [])
          return { workflow: workflow.id, node: targetNode.id, action: "steer" }
        })
      }
      case "edge": {
        if (cmd.action === "add") {
          const from = findNode(cmd.fromNode ?? ""), to = findNode(cmd.toNode ?? "")
          if (!from || !to) return failCommand("node_not_found", "Both from_node and to_node must exist in this workflow.")
          if (from.id === to.id) return failCommand("invalid_edge", "Cannot connect a node to itself.")
          const edgeId = crypto.randomUUID()
          return runAsync("workflow_edge_failed", async () => {
            await controller.design({ kind: "edge_add", workflow_id: workflow.id, edge: { id: edgeId, from_node_id: from.id, to_node_id: to.id, source_side: cmd.sourceSide ?? "right", target_side: cmd.targetSide ?? "left" } })
            return { workflow: workflow.id, action: "add", edge: edgeId, from_node: from.id, to_node: to.id }
          })
        }
        const targetEdge = findEdge(cmd.edge ?? "")
        if (!targetEdge) return failCommand("edge_not_found", `No edge "${cmd.edge ?? ""}" in this workflow.`)
        if (cmd.action === "delete") {
          return runAsync("workflow_edge_failed", async () => {
            await controller.design({ kind: "edge_remove", workflow_id: workflow.id, edge_id: targetEdge.id })
            return { workflow: workflow.id, action: "delete", edge: targetEdge.id }
          })
        }
        return runAsync("workflow_edge_failed", async () => {
          await controller.design({ kind: "edge_update", workflow_id: workflow.id, edge_id: targetEdge.id, patch: { validation_policy: cmd.validationPolicy ?? null } })
          return { workflow: workflow.id, action: "update", edge: targetEdge.id, validation_policy: cmd.validationPolicy ?? null }
        })
      }
      case "endpoint": {
        if (cmd.action === "select_queue") {
          const shown = inspector?.type === "endpoint" ? inspector.id.slice("endpoint:".length) : null
          const ep = cmd.endpoint ? findEndpoint(cmd.endpoint) : undefined
          if (shown && (!cmd.endpoint || ep?.id === shown)) return // The mounted EndpointSettings of that entry point selects it
          if (!ep) return failCommand("endpoint_not_found", `No entry point "${cmd.endpoint ?? ""}" in this workflow.`)
          const queue = findQueue(cmd.queue ?? "")
          if (!queue) return failCommand("queue_not_found", `No queue "${cmd.queue ?? ""}" on this workflow.`)
          envelope.handled = true
          envelope.pending = new Promise<void>(resolve => {
            const timer = setTimeout(() => {
              setQueueRequest(null)
              envelope.code = "queue_not_selected"
              envelope.message = `The entry point "${ep.alias || ep.id}" did not open on queue "${queue.alias || queue.id}".`
              resolve()
            }, 5_000)
            setQueueRequest({ endpoint: ep.id, queue: queue.id, done: shownQueue => {
              clearTimeout(timer)
              setQueueRequest(null)
              if (shownQueue === queue.id) envelope.detail = { workflow: workflow.id, endpoint: ep.id, queue: queue.id }
              else { envelope.code = "queue_not_selected"; envelope.message = `The entry point "${ep.alias || ep.id}" did not open on queue "${queue.alias || queue.id}".` }
              resolve()
            } })
          })
          select(null); inspect({ type: "endpoint", id: `endpoint:${ep.id}` })
          return
        }
        if (cmd.action === "add") {
          const targetNode = findNode(cmd.node ?? "")
          if (!targetNode) return failCommand("node_not_found", `No node "${cmd.node ?? ""}" in this workflow.`)
          const endpointId = crypto.randomUUID()
          const targetAgent = session.agents?.find(item => item.id === targetNode.agent_id)
          const alias = cmd.alias?.trim() ? workflowAlias(cmd.alias) : nextEndpointAlias(workflowNodeDisplayName(targetNode, targetAgent?.alias, targetNode.id), (workflow.endpoints ?? []).map(item => item.alias))
          return runAsync("workflow_endpoint_failed", async () => {
            await controller.design({ kind: "endpoint_add", workflow_id: workflow.id, endpoint: { id: endpointId, alias, entry_node_id: targetNode.id } })
            return { workflow: workflow.id, action: "add", endpoint: endpointId, alias, node: targetNode.id }
          })
        }
        const ep = findEndpoint(cmd.endpoint ?? "")
        if (!ep) return failCommand("endpoint_not_found", `No entry point "${cmd.endpoint ?? ""}" in this workflow.`)
        if (cmd.action === "delete") {
          return runAsync("workflow_endpoint_failed", async () => {
            await controller.design({ kind: "endpoint_remove", workflow_id: workflow.id, endpoint_id: ep.id })
            return { workflow: workflow.id, action: "delete", endpoint: ep.id }
          })
        }
        const targetNode = cmd.node ? findNode(cmd.node) : undefined
        if (cmd.node && !targetNode) return failCommand("node_not_found", `No node "${cmd.node}" in this workflow.`)
        const patch = {
          ...(targetNode ? { entry_node_id: targetNode.id } : {}),
          ...(cmd.alias !== undefined ? { alias: cmd.alias?.trim() ? workflowAlias(cmd.alias) : null } : {}),
        }
        return runAsync("workflow_endpoint_failed", async () => {
          await controller.design({ kind: "endpoint_update", workflow_id: workflow.id, endpoint_id: ep.id, patch })
          return { workflow: workflow.id, action: "update", endpoint: ep.id }
        })
      }
      case "queue": {
        if (cmd.action === "refresh") {
          return runAsync("workflow_queue_failed", async () => { await controller.refresh(); return { workflow: workflow.id, action: "refresh" } })
        }
        if (cmd.action === "create") {
          return runAsync("workflow_queue_failed", async () => {
            await controller.request(createWorkflowPromptQueueRequest(roomId, workflow.id, (cmd.alias ?? "").trim(), cmd.priority ?? 0))
            return { workflow: workflow.id, action: "create", alias: (cmd.alias ?? "").trim(), priority: cmd.priority ?? 0 }
          })
        }
        const queue = findQueue(cmd.queue ?? "")
        if (!queue) return failCommand("queue_not_found", `No queue "${cmd.queue ?? ""}" on this workflow.`)
        if (cmd.action === "clear") {
          return runAsync("workflow_queue_failed", async () => {
            await controller.request(clearWorkflowPromptQueueRequest(roomId, workflow.id, queue.id))
            return { workflow: workflow.id, action: "clear", queue: queue.id }
          })
        }
        if (cmd.action === "delete") {
          if (queue.id === "default" || queue.alias === "default") return failCommand("default_queue", "The default queue cannot be deleted.")
          return runAsync("workflow_queue_failed", async () => {
            await controller.request(removeWorkflowPromptQueueRequest(roomId, workflow.id, queue.id))
            return { workflow: workflow.id, action: "delete", queue: queue.id }
          })
        }
        return runAsync("workflow_queue_failed", async () => {
          await controller.request(updateWorkflowPromptQueueRequest(roomId, workflow.id, queue.id, {
            ...(cmd.alias !== undefined ? { alias: cmd.alias.trim() } : {}),
            ...(cmd.priority !== undefined ? { priority: cmd.priority } : {}),
            ...(cmd.enabled !== undefined ? { enabled: cmd.enabled } : {}),
          }))
          return { workflow: workflow.id, action: "update", queue: queue.id }
        })
      }
      case "schema": {
        const assignSchema = async (id: string | null) => {
          if (!cmd.scope) return
          if (cmd.scope === "final_output") {
            await controller.design({ kind: "workflow_update", workflow_id: workflow.id, patch: { run_output_schema_ref: id } })
            return
          }
          if (cmd.scope === "intermediate_output") {
            const targetNode = findNode(cmd.targetId ?? "")
            if (!targetNode) throw new Error(`No node "${cmd.targetId ?? ""}" in this workflow.`)
            await controller.design({ kind: "node_update", workflow_id: workflow.id, node_id: targetNode.id, patch: { intermediate_output_schema_ref: id } })
            return
          }
          const targetEdge = findEdge(cmd.targetId ?? "")
          if (!targetEdge) throw new Error(`No edge "${cmd.targetId ?? ""}" in this workflow.`)
          await controller.design({ kind: "edge_update", workflow_id: workflow.id, edge_id: targetEdge.id, patch: { handoff_schema_ref: id } })
        }
        if (cmd.action === "assign") {
          if (!cmd.scope) return failCommand("invalid_input", "scope is required when action is \"assign\"")
          const matched = cmd.schemaId === null ? null : findSchema(cmd.schemaId ?? "")
          if (cmd.schemaId !== null && !matched) return failCommand("schema_not_found", `No schema "${cmd.schemaId ?? ""}" in this workflow.`)
          return runAsync("workflow_schema_failed", async () => {
            await assignSchema(matched?.id ?? null)
            return { workflow: workflow.id, action: "assign", scope: cmd.scope, schema_id: matched?.id ?? null }
          })
        }
        if (cmd.action === "delete") {
          const matched = findSchema(cmd.schemaId ?? "")
          if (!matched) return failCommand("schema_not_found", `No schema "${cmd.schemaId ?? ""}" in this workflow.`)
          const inUse = workflow.run_output_schema_ref === matched.id || workflow.nodes?.some(item => item.intermediate_output_schema_ref === matched.id) || workflow.edges?.some(item => item.handoff_schema_ref === matched.id)
          if (inUse) return failCommand("schema_in_use", `Schema "${matched.alias || matched.id}" is still assigned.`)
          return runAsync("workflow_schema_failed", async () => {
            await controller.design({ kind: "schema_remove", workflow_id: workflow.id, schema_id: matched.id })
            return { workflow: workflow.id, action: "delete", schema_id: matched.id }
          })
        }
        if (cmd.action === "test") {
          const rawJson = cmd.schemaJson
          try {
            let value: unknown
            if (rawJson !== undefined) {
              const parsed = parseWorkflowSchemaJsonc(rawJson)
              if (!parsed.ok) throw new Error(parsed.message)
              value = parsed.value
            } else {
              const matched = findSchema(cmd.schemaId ?? "")
              if (!matched) throw new Error(`No schema "${cmd.schemaId ?? ""}" in this workflow.`)
              value = matched.schema
            }
            const result = validateWorkflowPayloadDraft7(value, sampleSchemaValue(value))
            envelope.handled = true
            envelope.detail = { workflow: workflow.id, action: "test", valid: result.ok, message: result.ok ? "Sample matches schema" : result.message }
          } catch (error) {
            failCommand("invalid_schema", error instanceof Error ? error.message : String(error))
          }
          return
        }
        const parsed = parseWorkflowSchemaJsonc(cmd.schemaJson ?? "")
        if (!parsed.ok) return failCommand("invalid_schema", parsed.message)
        const checked = validateWorkflowSchemaDraft7(parsed.value)
        if (!checked.ok) return failCommand("invalid_schema", checked.message)
        if (cmd.action === "create") {
          let alias: string
          try { alias = workflowAlias(cmd.name ?? "") } catch (error) { return failCommand("invalid_input", error instanceof Error ? error.message : String(error)) }
          const schemaId = crypto.randomUUID()
          return runAsync("workflow_schema_failed", async () => {
            await controller.design({ kind: "schema_add", workflow_id: workflow.id, schema: { id: schemaId, alias, description: cmd.description?.trim() || null, schema: parsed.value } })
            await assignSchema(schemaId)
            return { workflow: workflow.id, action: "create", schema_id: schemaId, alias }
          })
        }
        const matched = findSchema(cmd.schemaId ?? "")
        if (!matched) return failCommand("schema_not_found", `No schema "${cmd.schemaId ?? ""}" in this workflow.`)
        let alias: string
        try { alias = workflowAlias(cmd.name ?? matched.alias ?? matched.id) } catch (error) { return failCommand("invalid_input", error instanceof Error ? error.message : String(error)) }
        return runAsync("workflow_schema_failed", async () => {
          await controller.design({ kind: "schema_update", workflow_id: workflow.id, schema_id: matched.id, patch: { alias, description: cmd.description !== undefined ? (cmd.description?.trim() || null) : (matched.description ?? null), schema: parsed.value } })
          await assignSchema(matched.id)
          return { workflow: workflow.id, action: "update", schema_id: matched.id, alias }
        })
      }
      case "schedule": {
        if (cmd.action === "enable" || cmd.action === "disable" || cmd.action === "delete") {
          const schedules = workflowSchedulesForSession(liveSession).filter(item => item.workflow_id === workflow.id)
          const matched = schedules.find(item => item.id === cmd.schedule)
          if (!matched) return failCommand("schedule_not_found", `No schedule "${cmd.schedule ?? ""}" on this workflow.`)
          return runAsync("workflow_schedule_failed", async () => {
            await controller.request(cmd.action === "delete" ? removeWorkflowScheduleRequest(roomId, matched.id) : setWorkflowScheduleEnabledRequest(roomId, matched.id, cmd.action === "enable"))
            return { workflow: workflow.id, action: cmd.action, schedule: matched.id }
          })
        }
        const built = workflowScheduleTriggerFromBuilder({
          mode: (cmd.mode ?? "daily") as WorkflowScheduleBuilderMode,
          cron: cmd.cron ?? "0 * * * * *",
          timezone: cmd.timezone ?? "UTC",
          time: cmd.time ?? "09:00:00",
          weekdays: cmd.weekdays ?? ["1"],
          monthDay: cmd.monthDay ?? "1",
          intervalValue: cmd.intervalValue ?? "15",
          intervalUnit: (cmd.intervalUnit ?? "minutes") as WorkflowScheduleIntervalUnit,
        })
        if (!built.trigger) return failCommand("invalid_schedule", built.error)
        const trigger = built.trigger
        if (cmd.action === "preview") {
          return runAsync("workflow_schedule_failed", async () => {
            const response = await controller.request(previewWorkflowScheduleRequest(trigger, null, 3))
            const data = readRecordField(readRecordField(response, "WorkflowSchedulePreviewed"), "preview")
            return { workflow: workflow.id, action: "preview", next_run_at_ms: Array.isArray(data?.next_run_at_ms) ? data.next_run_at_ms : [] }
          })
        }
        const ep = cmd.endpoint ? findEndpoint(cmd.endpoint) : workflow.endpoints?.[0]
        if (!ep) return failCommand("endpoint_not_found", "No entry point found for schedule.")
        const queues = liveSession.workflow_prompt_queues?.filter(item => item.workflow_id === workflow.id) ?? []
        const queueId = cmd.queue ? findQueue(cmd.queue)?.id : queues[0]?.id
        if (!queueId) return failCommand("queue_not_found", "No prompt queue available on this workflow.")
        return runAsync("workflow_schedule_failed", async () => {
          await controller.request(createWorkflowScheduleRequest(roomId, workflow.id, ep.id, trigger, (cmd.prompt ?? "").trim(), (cmd.overlap ?? "skip") as WorkflowScheduleOverlapPolicy, cmd.maxRuns, queueId))
          return { workflow: workflow.id, action: "create", endpoint: ep.id, queue: queueId }
        })
      }
      case "publication": {
        const pubs = liveSession.workflow_publications?.filter(item => item.workflow_id === workflow.id) ?? []
        if (cmd.action === "create") {
          const ep = cmd.endpoint ? findEndpoint(cmd.endpoint) : workflow.endpoints?.[0]
          if (!ep) return failCommand("endpoint_not_found", "No entry point found for HTTP trigger.")
          const queues = liveSession.workflow_prompt_queues?.filter(item => item.workflow_id === workflow.id) ?? []
          const queueId = cmd.queue ? findQueue(cmd.queue)?.id : queues[0]?.id
          if (!queueId) return failCommand("queue_not_found", "No prompt queue available on this workflow.")
          const parsed = parsePublicationAdvanced({
            inputSchemaText: cmd.inputSchema ?? "",
            traceExposureText: cmd.traceExposure ?? "",
            syncTimeoutMs: String(cmd.syncTimeoutMs ?? 30000),
            pollMs: String(cmd.pollMs ?? 250),
          })
          if (!parsed.ok) return failCommand("invalid_publication", parsed.message)
          const alias = (cmd.name?.trim() || defaultPublicationName(workflow, ep, queueId, "human_http"))
          const route = (cmd.route?.trim() || "/")
          return runAsync("workflow_publication_failed", async () => {
            await controller.request(createWorkflowPublicationRequest(roomId, workflow.id, ep.id, {
              ...publicationOptions({
                type: "human_http",
                queueRef: queueId,
                alias,
                route,
                humanMethod: cmd.method ?? "GET_POST",
                humanParser: cmd.parser ?? "query_params",
                humanMode: cmd.mode ?? "async",
                inputSchema: parsed.inputSchema,
                traceExposure: parsed.traceExposure,
                syncTimeoutMs: parsed.syncTimeoutMs,
                pollMs: parsed.pollMs,
              }),
              expectedWorkflowRevision: workflow.revision ?? 0,
              operationKey: crypto.randomUUID(),
            }))
            return { workflow: workflow.id, action: "create", endpoint: ep.id, alias, route }
          })
        }
        const pub = pubs.find(item => item.id === cmd.publication) ?? pubs.find(item => sameText(item.alias, cmd.publication ?? ""))
        if (!pub) return failCommand("publication_not_found", `No publication "${cmd.publication ?? ""}" on this workflow.`)
        if (cmd.action === "disable") {
          return runAsync("workflow_publication_failed", async () => {
            await controller.request(disableWorkflowPublicationRequest(roomId, pub.id))
            return { workflow: workflow.id, action: "disable", publication: pub.id }
          })
        }
        const runtimeAction = cmd.action
        return runAsync("workflow_publication_failed", async () => {
          const outcome = await controller.publicationRuntime(pub.id, runtimeAction)
          return { workflow: workflow.id, action: runtimeAction, publication: pub.id, status: outcome.status }
        })
      }
      case "notification": {
        if (cmd.action === "set_exit_enabled") {
          const targetNode = findNode(cmd.node ?? "")
          if (!targetNode) return failCommand("node_not_found", `No node "${cmd.node ?? ""}" in this workflow.`)
          return runAsync("workflow_notification_failed", async () => {
            await controller.request(registerWorkflowNotificationSourceRequest(roomId, workflow.id, targetNode.id, cmd.enabled === true))
            return { workflow: workflow.id, action: "set_exit_enabled", node: targetNode.id, enabled: cmd.enabled === true }
          })
        }
        const ep = cmd.endpoint ? findEndpoint(cmd.endpoint) : workflow.endpoints?.[0]
        if (!ep) return failCommand("endpoint_not_found", "No entry point found for notification binding.")
        if (cmd.action === "subscribe") {
          const queues = liveSession.workflow_prompt_queues?.filter(item => item.workflow_id === workflow.id) ?? []
          const queueId = cmd.queue ? findQueue(cmd.queue)?.id ?? null : queues[0]?.id ?? null
          if (!cmd.sourceId && (!cmd.installationId || !cmd.eventName)) {
            return failCommand("invalid_input", "Provide source_id for a workflow source, or installation_id and event_name for an app source.")
          }
          return runAsync("workflow_notification_failed", async () => {
            let publicationId = liveSession.workflow_publications?.find(row => row.workflow_id === workflow.id && row.endpoint_id === ep.id && row.kind === "event_based" && row.queue_ref === queueId)?.id
            if (!publicationId) {
              const response = await controller.request(createWorkflowPublicationRequest(roomId, workflow.id, ep.id, { kind: "event_based", queueRef: queueId, expectedWorkflowRevision: workflow.revision ?? 0, operationKey: crypto.randomUUID() }))
              const created = readRecordField(readRecordField(response, "WorkflowPublicationCreated"), "publication")
              if (typeof created?.id !== "string") throw new Error("The kernel did not create the notification trigger.")
              publicationId = created.id
            }
            if (cmd.sourceId) {
              await controller.request({ AttachWorkflowNotification: { session_id: roomId, source_id: cmd.sourceId, publication_ref: publicationId } })
            } else {
              await controller.request({ ConfigureAppAutomation: { installation_id: cmd.installationId, automation_id: `notification-${crypto.randomUUID()}`, expected_revision: 0, event_name: cmd.eventName, session_id: roomId, publication_ref: publicationId, queue_ref: null, scheduled: false } })
            }
            return { workflow: workflow.id, action: "subscribe", endpoint: ep.id, publication: publicationId }
          })
        }
        return runAsync("workflow_notification_failed", async () => {
          const inventory = await notificationInventory(value => controller.query(value), roomId, true)
          const bindings = endpointNotificationBindings(inventory, roomId, workflow.id, ep.id, liveSession.workflow_publications ?? [])
          const matched = bindings.find(item =>
            (cmd.bindingId && item.id === cmd.bindingId)
            || (cmd.sourceId && "workflow" in item.source.source && item.source.source.workflow.source_id === cmd.sourceId)
            || (cmd.installationId && cmd.eventName && "app" in item.source.source && item.source.source.app.installation_id === cmd.installationId && item.source.source.app.event_name === cmd.eventName),
          )
          if (!matched) throw new Error("No matching notification binding found on this entry point.")
          await controller.request(matched.remove)
          return { workflow: workflow.id, action: "unsubscribe", endpoint: ep.id, binding: matched.id }
        })
      }
      case "code": {
        if (cmd.action === "rebuild" || cmd.action === "update") {
          if (!workflow.code_source) return failCommand("no_code_source", "This workflow has no bound code source.")
          return runAsync("workflow_code_failed", async () => {
            await controller.request(cmd.action === "rebuild"
              ? rebuildWorkflowCodeSourceRequest(roomId, workflow.id, workflow.revision ?? 0)
              : updateWorkflowCodeSourceFromWorkflowRequest(roomId, workflow.id, workflow.revision ?? 0))
            return { workflow: workflow.id, action: cmd.action }
          })
        }
        return runAsync("workflow_code_failed", async () => {
          const source = await controller.code(workflow.id)
          if (cmd.action === "copy") {
            await globalThis.navigator?.clipboard?.writeText?.(source)
            return { workflow: workflow.id, action: "copy", bytes: source.length }
          }
          const filename = downloadWorkflowCode(workflow, source)
          return { workflow: workflow.id, action: "download", filename, bytes: source.length, source }
        })
      }
      default:
        return
    }
  })
  const recovery = state.bridgeLoadFailed ? <div className="workflow-settings" data-chunk-failed><ChunkLoadFailed message="This Workflow did not load." /></div> : null
  if (!workflow || !state.session) return <div className="workflow-stage workflow-stage-empty" aria-label="Empty workflow canvas">
    {recovery}
    {state.phase === "ready" && state.session && workflows.length === 0 && create ? <ActionControl action="workflow.new"><button type="button" className="desktop-tile desktop-new-room-tile" disabled={creatingWorkflow} onClick={create}>
      <span className="desktop-icon-bubble desktop-add-icon"><Icon name="plus" /></span>
      <span className="desktop-tile-caption"><strong>Create Workflow</strong></span>
    </button></ActionControl> : null}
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
  const starting = state.starting?.has(workflow.id) === true
  const status = latestRun?.status?.toLowerCase() === "paused" ? "paused" : latestRun || starting ? "running" : "idle"
  const endpoint = workflow.endpoints?.[0]
  const inspectorTitle = inspector?.type === "node_extensions" ? ["Node extensions", `for ${workflowNodeAgentName(agent?.alias, agent?.id) || "Agent"}`] : inspector?.type === "node" ? ["Node", workflowNodeDisplayName(node, agent?.alias, "Agent")] : inspector?.type === "workflow" ? ["Workflow", workflow.alias || workflow.id] : inspector?.type === "edge" ? ["Edge", inspector.id] : inspector?.type === "endpoint" ? ["Entry point", inspector.id.slice("endpoint:".length)] : ["Exit", inspector?.id.slice("exit:".length)]
  const workflowReady = surface !== "canvas" || graph.nodes.length === 0 || canvasReady
  return <><div ref={workbenchRef} className="workflow-workbench" data-workflow-workbench={workflow.id} data-workflow-ready={workflowReady}>
    <header className="workflow-command-bar">
      <nav className="workflow-view-tabs" aria-label="Workflow views">{viewOptions.map(([id, title]) => <ActionControl key={id} action="workflow.surface"><button type="button" className={surface === id ? "active" : ""} data-phone-section={id} aria-current={surface === id || undefined} aria-pressed={surface === id} onClick={() => { setSurface(id); setViewMenuOpen(false) }}>{title}</button></ActionControl>)}</nav>
      <div ref={viewMenu} className="workflow-view-overflow">
        <ActionControl action="workflow.surface"><button type="button" className={`workflow-view-overflow-trigger${viewMenuOpen ? " active" : ""}`} aria-label="Workflow views" aria-haspopup="menu" aria-expanded={viewMenuOpen} onClick={() => setViewMenuOpen(value => !value)}><Icon name="plus" /></button></ActionControl>
        <div className="provider-menu workflow-view-menu" aria-label="Workflow views" role="menu" hidden={!viewMenuOpen}>
          <div className="agent-option-choices">{viewOptions.map(([id, title]) => <ActionControl key={id} action="workflow.surface"><button type="button" className={`agent-option-choice${surface === id ? " selected" : ""}`} role="menuitemradio" aria-checked={surface === id} onClick={() => { setSurface(id); setViewMenuOpen(false) }}><span>{title}</span></button></ActionControl>)}</div>
        </div>
      </div>
      {phone && surface === "canvas" && <ActionControl action="workflow.inspect"><button type="button" className="workflow-settings-button" aria-label="Select by name" data-phone-section="pick" onClick={event => { event.currentTarget.focus(); setPicking(true) }}>Select by name</button></ActionControl>}
      <div className="workflow-run-controls"><span className={`workflow-run-status ${status}`}><span />{status === "running" ? "Running" : status === "paused" ? "Paused" : "Idle"}</span>
        <ActionControl action="workflow.run"><button type="button" aria-label="Run workflow" disabled={!endpoint || unfinished.length > 0 || starting || creating !== null} onClick={() => endpoint && unfinished.length === 0 && !creating && run(() => controller.request(invokeWorkflowEndpointRequest(roomId, workflow.id, endpoint.id)))}><Icon name="play" /></button></ActionControl>
        <ActionControl action="workflow.run"><button type="button" aria-label={`${pausePaused ? "Resume" : "Pause"} workflow`} disabled={!pauseTarget} title={pauseReason} onClick={() => pauseTarget && run(() => controller.request(pauseTarget.status?.toLowerCase() === "paused" ? resumeWorkflowRunRequest(roomId, pauseTarget.id) : pauseWorkflowRunRequest(roomId, pauseTarget.id)))}><Icon name={pausePaused ? "play" : "pause"} /></button></ActionControl>
        <ActionControl action="workflow.run"><button type="button" aria-label="Stop workflow" disabled={!stopTarget} title={stopReason} onClick={() => stopTarget && run(() => controller.request(cancelWorkflowRunRequest(roomId, stopTarget.id)))}><Icon name="stop" /></button></ActionControl>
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
        <header className="workflow-inspector-head"><span><small>{inspectorTitle[0]}</small><strong data-tooltip={inspectorTitle[1]} data-tooltip-overflow="">{inspectorTitle[1]}</strong></span><ActionControl action="workflow.inspect"><button type="button" aria-label="Close inspector" onClick={() => inspect(null)}><Icon name="close" /></button></ActionControl></header>
        <div className="workflow-inspector-body">
          {inspector.type === "node" && node ? <NodeSettings key={`${workflow.id}:${node.id}`} node={node} workflow={workflow} agent={agent} controller={controller} room={room} navigator={navigator} kernelId={kernelId} roomId={roomId} requestedTab={requestedTab} /> : null}
          {inspector.type === "node_extensions" && node?.agent_id ? <RoomExtensions key={node.agent_id} navigator={navigator} kernelId={kernelId} roomId={roomId} agentId={node.agent_id} fixedAgent onChanged={() => { void controller.refresh() }} /> : null}
          {inspector.type === "workflow" ? <WorkflowConfiguration key={workflow.id} controller={controller} navigator={navigator} kernelId={kernelId} roomId={roomId} workflow={workflow} run={run} requestedTab={requestedTab} /> : null}
          {inspector.type === "edge" ? workflow.edges?.filter(edge => edge.id === inspector.id).map(edge => <EdgeSettings key={edge.id} workflow={workflow} edge={edge} session={session} controller={controller} run={run} />) : null}
          {inspector.type === "endpoint" ? workflow.endpoints?.filter(endpoint => endpoint.id === inspector.id.slice("endpoint:".length)).map(endpoint => <EndpointSettings key={endpoint.id} workflow={workflow} endpoint={endpoint} session={session} roomId={roomId} controller={controller} run={run} initialQueue={queueRequest?.endpoint === endpoint.id ? queueRequest.queue : undefined} onQueueSelected={queueRequest?.endpoint === endpoint.id ? queueRequest.done : undefined} sourceLocation={source => notificationSourcePlace(navigator, kernelId, source)} />) : null}
          {inspector.type === "exit" ? workflow.nodes?.filter(node => node.id === inspector.id.slice("exit:".length)).map(node => <ExitSettings kernelId={kernelId} key={node.id} workflow={workflow} node={node} session={session} controller={controller} run={run} listenerLocation={row => notificationSourcePlace(navigator, kernelId, { group: "Workflows", kernelId: String(row.target_kernel_id), roomId: String(row.session_id) })} />) : null}
        </div>
      </ServiceInspector> : null}</div> : null}
      {surface !== "canvas" ? <WorkflowSurface markedRun={typeof tab.workflowRunId === "string" ? tab.workflowRunId : null} surface={surface} session={session} workflow={workflow} controller={controller} roomId={roomId} run={run} /> : null}
    </div>
    <footer className={`workflow-console${logs ? " open" : ""}`}><ActionControl action="workflow.logs"><button type="button" className="workflow-console-toggle" data-phone-section="workflow-logs" aria-label="Machine logs" aria-expanded={logs} onClick={() => setLogs(value => !value)}><Icon name="code" /><span>Logs</span><small>{outputLogs.length}</small><span className="workflow-console-chevron">{logs ? "⌄" : "⌃"}</span></button></ActionControl>{logs ? <ServicePage label="Machine logs" back={() => setLogs(false)}><div className="workflow-console-body"><header><span>Machine logs</span><small>inputs / outputs / events</small></header>{outputLogs.map(entry => <div key={entry.id} className="workflow-console-row"><span>{formatLocaleTime(entry.atMs)}</span><span>{entry.event}</span><span>{entry.label}</span><span>{entry.detail}</span></div>)}</div></ServicePage> : null}</footer>
  </div></>
})

export default WorkflowWorkbench

function sampleSchemaValue(schema: unknown, depth = 0): unknown {
  if (!schema || typeof schema !== "object" || depth > 20) return null
  const value = schema as { type?: unknown; default?: unknown; const?: unknown; minimum?: number; enum?: unknown[]; items?: unknown; properties?: Record<string, unknown> }
  if (Object.hasOwn(value, "const")) return value.const
  if (value.enum?.length) return value.enum[0]
  if (value.default !== undefined) return value.default
  const type = Array.isArray(value.type) ? value.type.find(item => item !== "null") : value.type
  if (type === "object" || value.properties) return Object.fromEntries(Object.entries(value.properties ?? {}).map(([key, child]) => [key, sampleSchemaValue(child, depth + 1)]))
  if (type === "array") return []
  if (type === "number" || type === "integer") return value.minimum ?? 0
  if (type === "boolean") return true
  if (type === "null") return null
  return "Example output"
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Ported from the approved prototype's workflow-flow.jsx. Only its sample graph is replaced.
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react"
import { Background, Controls, Handle, Panel, Position, ReactFlow, applyNodeChanges, type Edge, type NodeProps, type ReactFlowInstance } from "@xyflow/react"
import type { WorkflowCanvasLayoutPatch } from "@chariox/terminal-domain"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { ActionControl } from "../action-control.js"
import type { WorkflowViewports } from "./workflow-viewports.js"
import type { GraphNode } from "./workflow-graph.js"

const PortNode = memo(function PortNode({ data }: NodeProps<GraphNode>) {
  const entry = data.inspectorType === "endpoint"
  return <div className={`wf-port-node ${entry ? "entry" : "exit"}`}>
    {!entry && <Handle type="target" position={Position.Left} />}
    <span className="wf-port-kind">{entry ? "IN" : "OUT"}</span>
    <span className="wf-port-copy"><span>{data.label}</span><span>{data.detail}</span></span>
    {entry && <Handle type="source" position={Position.Right} />}
  </div>
})

type InteractiveNode = GraphNode & { data: GraphNode["data"] & { editExtensions: (id: string) => void } }

const DEFAULT_TARGET_SIDES = ["left"] as const
const DEFAULT_SOURCE_SIDES = ["right"] as const
const EMPTY_EXTENSIONS: readonly { readonly kind: string; readonly name: string }[] = []

const AgentNode = memo(function AgentNode({ id, data }: NodeProps<InteractiveNode>) {
  const extensions = data.extensions ?? EMPTY_EXTENSIONS
  const targetSides = data.targetSides?.length ? data.targetSides : DEFAULT_TARGET_SIDES
  const sourceSides = data.sourceSides?.length ? data.sourceSides : DEFAULT_SOURCE_SIDES
  return <div className="wf-agent-node">
    {targetSides.map(side => <Handle key={side} id={`${side}-target`} type="target" position={side as Position} />)}
    <div className="wf-agent-main">
      <span className={`wf-agent-state${data.working ? " working" : ""}`} aria-hidden="true" />
      <span className="wf-agent-name">{data.label}</span>
      <span className="wf-agent-provider">{data.provider}</span>
      <span className="wf-agent-detail">{data.detail}</span>
    </div>
    <div className="wf-agent-extensions">
      <div className="wf-agent-extension-labels">{extensions.map(grant => <span key={`${grant.kind}:${grant.name}`}>{grant.name}</span>)}</div>
      <ActionControl action="workflow.inspect"><ToolbarButton className="nodrag nopan" data-node-extension-add={id} data-extensions-active={data.extensionsActive ? "true" : "false"} label={`Edit extensions for ${data.label}`} onPointerDown={event => event.stopPropagation()} onClick={event => { event.preventDefault(); event.stopPropagation(); data.editExtensions(id) }}>+</ToolbarButton></ActionControl>
    </div>
    {sourceSides.map(side => <Handle key={side} id={`${side}-source`} type="source" position={side as Position} />)}
  </div>
})
const nodeTypes = { agent: AgentNode, port: PortNode }


export type Inspector = { readonly type: "node" | "node_extensions" | "endpoint" | "exit" | "edge" | "workflow"; readonly id: string } | null

export const WorkflowFlow = memo(function WorkflowFlow({ graph, viewKey, viewports, inspect, select, move, connect, add, onReady }: {
  readonly graph: { readonly nodes: GraphNode[]; readonly edges: Edge[] }
  readonly viewKey: string
  readonly viewports: WorkflowViewports
  readonly inspect: (inspector: Inspector) => void
  readonly select: (id: string | null) => void
  readonly move: (patch: WorkflowCanvasLayoutPatch) => void
  readonly connect: (source: string, target: string, sourceSide: "top" | "right" | "bottom" | "left", targetSide: "top" | "right" | "bottom" | "left") => void
  readonly add: (trigger: HTMLElement) => void
  /** Signals once React Flow has measured and laid out the current graph's nodes. */
  readonly onReady?: (ready: boolean) => void
}) {
  const viewport = useRef<HTMLDivElement>(null)
  const flow = useRef<ReactFlowInstance<InteractiveNode> | null>(null)
  // Read once: React Flow takes its viewport only when it mounts.
  const [remembered] = useState(() => viewports.get(viewKey))
  const fitFrame = useRef<number | null>(null)
  const rememberFrame = useRef<number | null>(null)
  const awaitingMeasurement = useRef(false)
  const knownNodes = useRef(new Set(graph.nodes.map(node => node.id)))
  const fit = useCallback(() => {
    const element = viewport.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view || !flow.current) return
    if (element.ownerDocument.visibilityState === "hidden" || element.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
    if (fitFrame.current !== null) view.cancelAnimationFrame(fitFrame.current)
    fitFrame.current = view.requestAnimationFrame(() => { fitFrame.current = null; void flow.current?.fitView({ padding: 0.16, maxZoom: 0.86 }).then(() => { if (flow.current) viewports.set(viewKey, flow.current.getViewport()); onReady?.(true) }) })
  }, [viewKey, viewports, onReady])
  useEffect(() => { if (graph.nodes.length === 0) onReady?.(true) }, [graph.nodes.length, onReady])
  // The canvas fits its nodes once they are measured; the fitted viewport is remembered two frames later, when React Flow has applied it.
  const rememberFitted = useCallback(() => {
    const element = viewport.current
    const view = element?.ownerDocument.defaultView
    if (!element || !view || viewports.get(viewKey)) { onReady?.(true); return }
    if (element.ownerDocument.visibilityState === "hidden" || element.closest("[hidden], [aria-hidden='true'], [data-phone-off-desk='true'], [data-phone-retained-hidden='true']")) return
    if (rememberFrame.current !== null) view.cancelAnimationFrame(rememberFrame.current)
    rememberFrame.current = view.requestAnimationFrame(() => {
      rememberFrame.current = view.requestAnimationFrame(() => {
        rememberFrame.current = null
        if (flow.current && !viewports.get(viewKey)) viewports.set(viewKey, flow.current.getViewport())
        onReady?.(true)
      })
    })
  }, [viewKey, viewports, onReady])
  useEffect(() => {
    const element = viewport.current, view = element?.ownerDocument.defaultView
    if (!element || !view || typeof view.ResizeObserver !== "function") return
    let width = -1, height = -1, hidden = false
    const observer = new view.ResizeObserver(entries => {
      const rect = entries[entries.length - 1]?.contentRect
      const nextWidth = rect ? Math.round(rect.width) : element.clientWidth
      const nextHeight = rect ? Math.round(rect.height) : element.clientHeight
      // Retained hidden phone windows report 0x0; skip hidden fitView calls and remember the hide so reveal fits pending nodes.
      if (nextWidth <= 0 || nextHeight <= 0) { hidden = true; return }
      const revealed = hidden
      hidden = false
      if (width < 0) {
        width = nextWidth; height = nextHeight
        if (revealed && awaitingMeasurement.current) fit()
        return
      }
      if (!revealed && width === nextWidth && height === nextHeight) return
      width = nextWidth; height = nextHeight
      if (awaitingMeasurement.current) fit()
    })
    observer.observe(element)
    return () => {
      observer.disconnect()
      if (fitFrame.current !== null) { view.cancelAnimationFrame(fitFrame.current); fitFrame.current = null }
      if (rememberFrame.current !== null) { view.cancelAnimationFrame(rememberFrame.current); rememberFrame.current = null }
    }
  }, [fit])
  const [nodes, setNodes] = useState(graph.nodes)
  useEffect(() => {
    let added = false
    const nextKnown = new Set<string>()
    for (let i = 0; i < graph.nodes.length; i++) {
      const id = graph.nodes[i]!.id
      if (!knownNodes.current.has(id)) added = true
      nextKnown.add(id)
    }
    knownNodes.current = nextKnown
    if (added) awaitingMeasurement.current = true
    setNodes(current => {
      let draggingById: Map<string, GraphNode> | null = null
      for (let i = 0; i < current.length; i++) {
        const old = current[i]!
        if (old.dragging) {
          draggingById ??= new Map()
          draggingById.set(old.id, old)
        }
      }
      if (draggingById === null) return graph.nodes
      const merged = new Array<GraphNode>(graph.nodes.length)
      for (let i = 0; i < graph.nodes.length; i++) {
        const node = graph.nodes[i]!
        const moving = draggingById.get(node.id)
        merged[i] = moving ? { ...node, position: moving.position, dragging: true } : node
      }
      return merged
    })
  }, [graph.nodes, fit])
  const editExtensions = useCallback((id: string) => { select(id); inspect({ type: "node_extensions", id }) }, [select, inspect])
  const interactiveNodes = useMemo<InteractiveNode[]>(() => {
    const result = new Array<InteractiveNode>(nodes.length)
    for (let i = 0; i < nodes.length; i++) {
      const node = nodes[i]!
      result[i] = { ...node, data: { ...node.data, editExtensions } }
    }
    return result
  }, [nodes, editExtensions])
  const agentNodeIds = useMemo(() => {
    const ids = new Set<string>()
    for (let i = 0; i < graph.nodes.length; i++) {
      const node = graph.nodes[i]!
      if (node.type === "agent") ids.add(node.id)
    }
    return ids
  }, [graph.nodes])
  const defaultEdgeOptions = useMemo(() => ({ style: { stroke: "var(--muted)", strokeWidth: 1.2 }, labelStyle: { fill: "var(--muted)", fontWeight: 400 }, labelBgStyle: { fill: "var(--desktop)", fillOpacity: 0.92 } }), [])
  return <ReactFlow<InteractiveNode> ref={viewport} onInit={instance => { flow.current = instance }}
    nodes={interactiveNodes} edges={graph.edges} nodeTypes={nodeTypes}
    defaultViewport={remembered ?? { x: 0, y: 0, zoom: 0.82 }} fitView={!remembered} fitViewOptions={{ padding: 0.16, maxZoom: 0.86 }} onMoveEnd={(_, viewport) => viewports.set(viewKey, viewport)}
    onNodesChange={changes => {
      setNodes(current => applyNodeChanges<GraphNode>(changes, current))
      if (!changes.some(change => change.type === "dimensions")) return
      if (awaitingMeasurement.current) { awaitingMeasurement.current = false; fit() } else rememberFitted()
    }}
    onNodeClick={(_, node) => { select(node.type === "agent" ? node.id : null); inspect({ type: node.data.inspectorType, id: node.id }) }}
    onPaneClick={() => { select(null); inspect(null) }}
    onEdgeClick={(_, edge) => { select(null); inspect({ type: "edge", id: edge.id }) }}
    onNodeDragStop={(_, node) => {
      const { x, y } = node.position
      move(node.type === "agent" ? { kind: "node_position", node_id: node.id, x, y } : node.data.inspectorType === "endpoint" ? { kind: "endpoint_position", endpoint_id: node.id.slice("endpoint:".length), x, y } : { kind: "exit_position", node_id: node.data.ownerNodeId!, x, y })
    }}
    onConnect={connection => { if (connection.source && connection.target) connect(connection.source, connection.target, (connection.sourceHandle?.replace("-source", "") || "right") as Position, (connection.targetHandle?.replace("-target", "") || "left") as Position) }}
    isValidConnection={connection => Boolean(connection.source && connection.target && connection.source !== connection.target && agentNodeIds.has(connection.source) && agentNodeIds.has(connection.target))}
    minZoom={0.25} maxZoom={1.8} snapToGrid snapGrid={[12, 12]} panOnScroll selectionOnDrag defaultEdgeOptions={defaultEdgeOptions} proOptions={{ hideAttribution: true }}
  >
    <Background gap={18} size={0.8} color="var(--muted)" />
    <Controls position="bottom-left" showInteractive={false} />
    <Panel position="top-left" className="wf-canvas-panel"><ActionControl action="workflow.node"><ToolbarButton onClick={event => add(event.currentTarget)} label="Add node">+</ToolbarButton></ActionControl></Panel>
    <Panel position="top-right" className="wf-canvas-panel"><ActionControl action="workflow.inspect"><ToolbarButton onClick={() => { select(null); inspect({ type: "workflow", id: "" }) }} label="Workflow settings">☰</ToolbarButton></ActionControl></Panel>
  </ReactFlow>
})

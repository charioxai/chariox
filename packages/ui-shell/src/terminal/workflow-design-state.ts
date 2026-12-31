// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {
  WorkflowCanvasLayoutPatch,
  WorkflowDesignOp,
} from "@chariox/kernel-transport/kernel-requests"
import type {
  RuntimeSessionSummary,
  RuntimeWorkflowCanvasLayout,
  RuntimeWorkflowSummary,
} from "@chariox/kernel-transport/runtime-types"

export function workflowSessionWithDesignOp(
  session: RuntimeSessionSummary,
  op: WorkflowDesignOp,
): RuntimeSessionSummary {
  const workflows = [...(session.workflows ?? [])]
  const replaceWorkflow = (
    workflowId: string,
    update: (workflow: RuntimeWorkflowSummary) => RuntimeWorkflowSummary,
  ) => {
    const index = workflows.findIndex((workflow) => workflow.id === workflowId)
    if (index >= 0) {
      workflows[index] = update(workflows[index])
    }
  }
  if (op.kind === "workflow_create") {
    const workflow = op.workflow
    if (!workflows.some((candidate) => candidate.id === workflow.id)) {
      workflows.push({
        id: workflow.id,
        alias: workflow.alias ?? null,
        flush_agent_context_before_run: workflow.flush_agent_context_before_run ?? null,
        run_output_schema_ref: workflow.run_output_schema_ref ?? null,
        schemas: [...(workflow.schemas ?? [])],
        revision: 1,
        canvas_layout: createEmptyWorkflowCanvasLayout(),
        nodes: [],
        edges: [],
        endpoints: [],
      })
    }
  } else if (op.kind === "workflow_update") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      ...op.patch,
      revision: (workflow.revision ?? 0) + 1,
    }))
  } else if (op.kind === "workflow_remove") {
    const index = workflows.findIndex((workflow) => workflow.id === op.workflow_id)
    if (index >= 0) {
      workflows.splice(index, 1)
    }
  } else if (op.kind === "schema_add") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      schemas: workflow.schemas?.some((schema) => schema.id === op.schema.id)
        ? workflow.schemas
        : [...(workflow.schemas ?? []), op.schema],
    }))
  } else if (op.kind === "schema_update") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      schemas: (workflow.schemas ?? []).map((schema) => schema.id === op.schema_id
        ? {
            ...schema,
            ...(Object.prototype.hasOwnProperty.call(op.patch, "alias") ? { alias: op.patch.alias ?? null } : {}),
            ...(Object.prototype.hasOwnProperty.call(op.patch, "description") ? { description: op.patch.description ?? null } : {}),
            ...(Object.prototype.hasOwnProperty.call(op.patch, "schema") ? { schema: op.patch.schema } : {}),
          }
        : schema),
    }))
  } else if (op.kind === "schema_remove") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      schemas: (workflow.schemas ?? []).filter((schema) => schema.id !== op.schema_id),
    }))
  } else if (op.kind === "node_add") {
    replaceWorkflow(op.workflow_id, (workflow) => {
      const node = op.node
      const nodes = workflow.nodes?.some((candidate) => candidate.id === node.id)
        ? workflow.nodes
        : [...(workflow.nodes ?? []), {
            id: node.id,
            agent_id: node.agent_id,
            public_label: node.label ?? null,
            instructions: node.instructions ?? null,
            can_complete_workflow_run: node.can_complete_workflow_run ?? null,
            can_emit_intermediate_run_output: node.can_emit_intermediate_run_output ?? null,
            wait_for_all_inputs: node.wait_for_all_inputs ?? null,
            intermediate_output_schema_ref: node.intermediate_output_schema_ref ?? null,
            max_turns: node.max_turns ?? null,
          }]
      return {
        ...workflow,
        revision: (workflow.revision ?? 0) + 1,
        nodes,
        canvas_layout: op.position
          ? workflowCanvasLayoutWithPosition(workflow.canvas_layout, "node", node.id, op.position)
          : workflow.canvas_layout ?? createEmptyWorkflowCanvasLayout(),
      }
    })
  } else if (op.kind === "node_update") {
    replaceWorkflow(op.workflow_id, (workflow) => {
      let shouldRemoveExitForUpdatedNode = false
      const nodes = (workflow.nodes ?? []).map((node) => node.id === op.node_id
        ? (() => {
            const hasCanComplete = Object.prototype.hasOwnProperty.call(op.patch, "can_complete_workflow_run")
            const hasCanEmitIntermediate = Object.prototype.hasOwnProperty.call(op.patch, "can_emit_intermediate_run_output")
            const canCompleteWorkflowRun = hasCanComplete
              ? op.patch.can_complete_workflow_run ?? null
              : node.can_complete_workflow_run
            const canEmitIntermediateRunOutput = hasCanEmitIntermediate
              ? op.patch.can_emit_intermediate_run_output ?? null
              : node.can_emit_intermediate_run_output
            shouldRemoveExitForUpdatedNode = hasCanComplete && canCompleteWorkflowRun === false
            return {
              ...node,
              ...(Object.prototype.hasOwnProperty.call(op.patch, "label") ? { public_label: op.patch.label ?? null } : {}),
              ...(Object.prototype.hasOwnProperty.call(op.patch, "instructions") ? { instructions: op.patch.instructions ?? null } : {}),
              can_complete_workflow_run: canCompleteWorkflowRun,
              can_emit_intermediate_run_output: canEmitIntermediateRunOutput,
              ...(Object.prototype.hasOwnProperty.call(op.patch, "wait_for_all_inputs") ? { wait_for_all_inputs: op.patch.wait_for_all_inputs ?? null } : {}),
              ...(Object.prototype.hasOwnProperty.call(op.patch, "intermediate_output_schema_ref") ? { intermediate_output_schema_ref: op.patch.intermediate_output_schema_ref ?? null } : {}),
              ...(Object.prototype.hasOwnProperty.call(op.patch, "max_turns") ? { max_turns: op.patch.max_turns ?? null } : {}),
            }
          })()
        : node)
      return {
        ...workflow,
        revision: (workflow.revision ?? 0) + 1,
        nodes,
        canvas_layout: shouldRemoveExitForUpdatedNode
          ? workflowCanvasLayoutWithoutPosition(workflow.canvas_layout, "exit", op.node_id)
          : workflow.canvas_layout,
      }
    })
  } else if (op.kind === "node_move") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      canvas_layout: workflowCanvasLayoutWithPosition(workflow.canvas_layout, "node", op.node_id, op.position),
    }))
  } else if (op.kind === "node_remove") {
    replaceWorkflow(op.workflow_id, (workflow) => {
      const removedEdgeIds = (workflow.edges ?? [])
        .filter((edge) => edge.from_node_id === op.node_id || edge.to_node_id === op.node_id)
        .map((edge) => edge.id)
      const layoutWithoutNode = workflowCanvasLayoutWithoutPosition(workflow.canvas_layout, "node", op.node_id)
      const canvasLayout = removedEdgeIds.length > 0
        ? workflowCanvasLayoutWithoutEdges(layoutWithoutNode, removedEdgeIds)
        : layoutWithoutNode
      return {
        ...workflow,
        revision: (workflow.revision ?? 0) + 1,
        nodes: (workflow.nodes ?? []).filter((node) => node.id !== op.node_id),
        edges: (workflow.edges ?? []).filter((edge) => edge.from_node_id !== op.node_id && edge.to_node_id !== op.node_id),
        canvas_layout: canvasLayout,
      }
    })
  } else if (op.kind === "edge_add") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      edges: workflow.edges?.some((edge) => edge.id === op.edge.id)
        ? workflow.edges
        : [...(workflow.edges ?? []), op.edge],
    }))
  } else if (op.kind === "edge_update") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      edges: (workflow.edges ?? []).map((edge) => edge.id === op.edge_id ? { ...edge, ...op.patch } : edge),
    }))
  } else if (op.kind === "edge_remove") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      edges: (workflow.edges ?? []).filter((edge) => edge.id !== op.edge_id),
      canvas_layout: workflowCanvasLayoutWithoutEdges(workflow.canvas_layout, [op.edge_id]),
    }))
  } else if (op.kind === "endpoint_add") {
    replaceWorkflow(op.workflow_id, (workflow) => {
      const endpoint = op.endpoint
      return {
        ...workflow,
        revision: (workflow.revision ?? 0) + 1,
        endpoints: workflow.endpoints?.some((candidate) => candidate.id === endpoint.id)
          ? workflow.endpoints
          : [...(workflow.endpoints ?? []), endpoint],
        canvas_layout: op.position
          ? workflowCanvasLayoutWithPosition(workflow.canvas_layout, "endpoint", endpoint.id, op.position)
          : workflow.canvas_layout ?? createEmptyWorkflowCanvasLayout(),
      }
    })
  } else if (op.kind === "endpoint_update") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      endpoints: (workflow.endpoints ?? []).map((endpoint) => endpoint.id === op.endpoint_id
        ? {
            ...endpoint,
            ...(Object.prototype.hasOwnProperty.call(op.patch, "alias") ? { alias: op.patch.alias ?? null } : {}),
            ...(op.patch.entry_node_id ? { entry_node_id: op.patch.entry_node_id } : {}),
          }
        : endpoint),
    }))
  } else if (op.kind === "endpoint_move") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      canvas_layout: workflowCanvasLayoutWithPosition(workflow.canvas_layout, "endpoint", op.endpoint_id, op.position),
    }))
  } else if (op.kind === "endpoint_remove") {
    replaceWorkflow(op.workflow_id, (workflow) => ({
      ...workflow,
      revision: (workflow.revision ?? 0) + 1,
      endpoints: (workflow.endpoints ?? []).filter((endpoint) => endpoint.id !== op.endpoint_id),
      canvas_layout: workflowCanvasLayoutWithoutPosition(workflow.canvas_layout, "endpoint", op.endpoint_id),
    }))
  }
  if (op.kind === "workflow_remove") {
    return {
      ...session,
      workflows,
      workflow_runs: session.workflow_runs
        ?.filter((run) => run.workflow_id !== op.workflow_id),
      workflow_prompt_queues: session.workflow_prompt_queues
        ?.filter((queue) => queue.workflow_id !== op.workflow_id),
      workflow_queued_prompts: session.workflow_queued_prompts
        ?.filter((prompt) => prompt.workflow_id !== op.workflow_id),
    }
  }
  return { ...session, workflows }
}

export function workflowSessionWithLayoutPatches(
  session: RuntimeSessionSummary,
  workflowId: string,
  patches: readonly WorkflowCanvasLayoutPatch[],
): RuntimeSessionSummary {
  return {
    ...session,
    workflows: (session.workflows ?? []).map((workflow) => {
      if (workflow.id !== workflowId) {
        return workflow
      }
      const previousLayout = workflow.canvas_layout ?? {}
      const nextLayout = {
        ...previousLayout,
        version: previousLayout.version ?? 1,
        revision: (previousLayout.revision ?? 0) + 1,
        coordinate_space: previousLayout.coordinate_space ?? "workflow-canvas-v1",
        nodes: { ...(previousLayout.nodes ?? {}) },
        endpoints: { ...(previousLayout.endpoints ?? {}) },
        exits: { ...(previousLayout.exits ?? {}) },
        edges: { ...(previousLayout.edges ?? {}) },
      }
      for (const patch of patches) {
        if (patch.kind === "node_position" && isFinitePoint(patch)) {
          nextLayout.nodes = { ...(nextLayout.nodes ?? {}), [patch.node_id]: { x: patch.x, y: patch.y } }
        } else if (patch.kind === "endpoint_position" && isFinitePoint(patch)) {
          nextLayout.endpoints = { ...(nextLayout.endpoints ?? {}), [patch.endpoint_id]: { x: patch.x, y: patch.y } }
        } else if (patch.kind === "exit_position" && isFinitePoint(patch)) {
          nextLayout.exits = { ...(nextLayout.exits ?? {}), [patch.node_id]: { x: patch.x, y: patch.y } }
        } else if (patch.kind === "edge_waypoints") {
          nextLayout.edges = {
            ...(nextLayout.edges ?? {}),
            [patch.edge_id]: { waypoints: patch.waypoints.filter(isFinitePoint).map((point) => ({ x: point.x, y: point.y })) },
          }
        }
      }
      return {
        ...workflow,
        canvas_layout: nextLayout,
      }
    }),
  }
}

export function createEmptyWorkflowCanvasLayout(): RuntimeWorkflowCanvasLayout {
  return {
    version: 1,
    revision: 0,
    coordinate_space: "workflow-canvas-v1",
    nodes: {},
    endpoints: {},
    exits: {},
    edges: {},
  }
}

export function workflowCanvasLayoutWithPosition(
  layout: RuntimeWorkflowSummary["canvas_layout"],
  kind: "node" | "endpoint" | "exit",
  id: string,
  position: { readonly x: number; readonly y: number },
): RuntimeWorkflowCanvasLayout {
  const next = {
    ...createEmptyWorkflowCanvasLayout(),
    ...(layout ?? {}),
    revision: (layout?.revision ?? 0) + 1,
    nodes: { ...(layout?.nodes ?? {}) },
    endpoints: { ...(layout?.endpoints ?? {}) },
    exits: { ...(layout?.exits ?? {}) },
    edges: { ...(layout?.edges ?? {}) },
  }
  if (!isFinitePoint(position)) {
    return next
  }
  if (kind === "node") {
    next.nodes = { ...(next.nodes ?? {}), [id]: { x: Math.round(position.x), y: Math.round(position.y) } }
  } else if (kind === "endpoint") {
    next.endpoints = { ...(next.endpoints ?? {}), [id]: { x: Math.round(position.x), y: Math.round(position.y) } }
  } else {
    next.exits = { ...(next.exits ?? {}), [id]: { x: Math.round(position.x), y: Math.round(position.y) } }
  }
  return next
}

export function workflowCanvasLayoutWithoutPosition(
  layout: RuntimeWorkflowSummary["canvas_layout"],
  kind: "node" | "endpoint" | "exit",
  id: string,
): RuntimeWorkflowCanvasLayout {
  const next = {
    ...createEmptyWorkflowCanvasLayout(),
    ...(layout ?? {}),
    revision: (layout?.revision ?? 0) + 1,
    nodes: { ...(layout?.nodes ?? {}) },
    endpoints: { ...(layout?.endpoints ?? {}) },
    exits: { ...(layout?.exits ?? {}) },
    edges: { ...(layout?.edges ?? {}) },
  }
  if (kind === "node") {
    const nodes = { ...(next.nodes ?? {}) }
    delete nodes[id]
    next.nodes = nodes
    const exits = { ...(next.exits ?? {}) }
    delete exits[id]
    next.exits = exits
  } else if (kind === "endpoint") {
    const endpoints = { ...(next.endpoints ?? {}) }
    delete endpoints[id]
    next.endpoints = endpoints
  } else {
    const exits = { ...(next.exits ?? {}) }
    delete exits[id]
    next.exits = exits
  }
  return next
}

function workflowCanvasLayoutWithoutEdges(
  layout: RuntimeWorkflowSummary["canvas_layout"],
  edgeIds: readonly string[],
): RuntimeWorkflowCanvasLayout {
  const edges = { ...(layout?.edges ?? {}) }
  for (const edgeId of edgeIds) {
    delete edges[edgeId]
  }
  return {
    ...createEmptyWorkflowCanvasLayout(),
    ...(layout ?? {}),
    revision: (layout?.revision ?? 0) + 1,
    nodes: { ...(layout?.nodes ?? {}) },
    endpoints: { ...(layout?.endpoints ?? {}) },
    exits: { ...(layout?.exits ?? {}) },
    edges,
  }
}

function isFinitePoint(point: { readonly x: number; readonly y: number }): boolean {
  return Number.isFinite(point.x) && Number.isFinite(point.y)
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { NavRowButton } from "../../design-system/NavRowButton.js"
import { memo } from "react"
import type { Edge } from "@xyflow/react"
import { ActionControl } from "../action-control.js"
import { Overlay } from "../overlay.js"
import type { GraphNode } from "./workflow-graph.js"
import type { Inspector } from "./workflow-flow.js"

const WorkflowPhonePicker = memo(function WorkflowPhonePicker({nodes, edges, choose, close}: {
  nodes: readonly GraphNode[]; edges: readonly Edge[]; choose: (target: NonNullable<Inspector>) => void; close: () => void
}) {
  const labelsById = new Map<string, string>()
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i]!
    labelsById.set(node.id, node.data.label)
  }
  const targets: Array<{ readonly id: string; readonly type: NonNullable<Inspector>["type"]; readonly label: string }> = []
  for (let i = 0; i < nodes.length; i++) {
    const node = nodes[i]!
    const label = node.data.inspectorType === "exit"
      ? `${node.data.label} · ${labelsById.get(node.data.ownerNodeId!) ?? node.data.ownerNodeId!}`
      : node.data.label
    targets.push({ id: node.id, type: node.data.inspectorType, label })
  }
  for (let i = 0; i < edges.length; i++) {
    const edge = edges[i]!
    if (edge.selectable === false) continue
    targets.push({
      id: edge.id,
      type: "edge",
      label: `${labelsById.get(edge.source) ?? edge.source} → ${labelsById.get(edge.target) ?? edge.target}`,
    })
  }
  return <Overlay className="phone-workflow-picker short-sheet" label="Select by name" deferFocus="after-transition" onClose={close}>
    {targets.map(target => <ActionControl key={`${target.type}\u0000${target.id}`} action="workflow.inspect"><NavRowButton data-phone-graph-target={target.id} onClick={event => {
      event.currentTarget.focus({preventScroll: true})
      choose(target)
    }}>{target.label}</NavRowButton></ActionControl>)}
  </Overlay>
})

export default WorkflowPhonePicker

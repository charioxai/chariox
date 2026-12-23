// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { MachineNode } from "../data/process-tree.js"

export type RowAction = "remove"
export interface MachineRow {
  readonly id: string
  readonly name: string
  readonly node: MachineNode
  readonly actions: readonly RowAction[]
}

export function machineRows(nodes: readonly MachineNode[]): MachineRow[] {
  return nodes.map(node => {
    const removable = node.children.length > 0 && node.children.every(child => child.kind === "kernel" && child.removable)
    return { id: node.id, name: node.label, node, actions: removable ? ["remove"] : [] }
  })
}

/** Live process updates must not reorder a list while the person is using it. */
export class RowOrder {
  private ids = new Set<string>()

  arrange(rows: readonly MachineRow[]): MachineRow[] {
    const byId = new Map(rows.map(row => [row.id, row]))
    for (const id of this.ids) if (!byId.has(id)) this.ids.delete(id)
    for (const row of rows) this.ids.add(row.id)
    return [...this.ids].map(id => byId.get(id)!)
  }
}

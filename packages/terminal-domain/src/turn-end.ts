// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel's own agent activity, which the Navigator already holds, says when a
// turn ends: an agent it listed as working is now listed as anything else.
import type { AgentsState } from "./navigator/agents-store.js"
import type { KernelId } from "./platform/kernel-link.js"
import type { Store } from "./store.js"

export interface TurnEnd { readonly kernelId: KernelId; readonly roomId: string; readonly agentId: string }

type WorkingTree = Map<string, Map<string, Set<string>>>

function addWorking(tree: WorkingTree, kernelId: string, roomId: string, agentId: string): void {
  let byRoom = tree.get(kernelId)
  if (!byRoom) {
    byRoom = new Map()
    tree.set(kernelId, byRoom)
  }
  let ids = byRoom.get(roomId)
  if (!ids) {
    ids = new Set()
    byRoom.set(roomId, ids)
  }
  ids.add(agentId)
}

function collectWorking(state: AgentsState): WorkingTree {
  const tree: WorkingTree = new Map()
  for (const kernelId in state) {
    const rooms = state[kernelId]
    if (!rooms) continue
    for (const roomId in rooms) {
      const listed = rooms[roomId]
      if (!listed) continue
      for (let i = 0; i < listed.length; i++) {
        const agent = listed[i]!
        if (agent.status === "working") addWorking(tree, kernelId, roomId, agent.id)
      }
    }
  }
  return tree
}

export function onTurnEnd(agents: Pick<Store<AgentsState>, "get" | "subscribe">, listener: (end: TurnEnd) => void): () => void {
  let before = collectWorking(agents.get())
  return agents.subscribe(() => {
    const state = agents.get()
    const next: WorkingTree = new Map()
    const ended: TurnEnd[] = []
    for (const kernelId in state) {
      const rooms = state[kernelId]
      if (!rooms) continue
      const prevRooms = before.get(kernelId)
      for (const roomId in rooms) {
        const listed = rooms[roomId]
        if (!listed) continue
        const prevWorking = prevRooms?.get(roomId)
        for (let i = 0; i < listed.length; i++) {
          const agent = listed[i]!
          if (agent.status === "working") {
            addWorking(next, kernelId, roomId, agent.id)
          } else if (prevWorking?.has(agent.id)) {
            ended.push({ kernelId: kernelId as KernelId, roomId, agentId: agent.id })
          }
        }
      }
    }
    before = next
    for (let i = 0; i < ended.length; i++) listener(ended[i]!)
  })
}

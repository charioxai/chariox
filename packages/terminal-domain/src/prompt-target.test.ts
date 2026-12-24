// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "./platform/kernel-link.js"
import { resolvePromptTarget, type AgentRef, type PromptContext, type PromptTarget, type RoomRef } from "./prompt-target.js"

const kernelA = "kernel-a" as KernelId
const kernelB = "kernel-b" as KernelId
const roomA: RoomRef = { kernelId: kernelA, sessionId: "s1" }
const roomB: RoomRef = { kernelId: kernelB, sessionId: "s1" }
const empty: RoomRef = { kernelId: kernelA, sessionId: "empty" }
const allHidden: RoomRef = { kernelId: kernelA, sessionId: "all-hidden" }
const oneHidden: RoomRef = { kernelId: kernelA, sessionId: "one-hidden" }
const offline: RoomRef = { kernelId: kernelB, sessionId: "offline" }
const loading: RoomRef = { kernelId: kernelA, sessionId: "loading" }
const deletedRoom: RoomRef = { kernelId: kernelA, sessionId: "deleted-room" }
const agent = (room: RoomRef, agentId: string): AgentRef => ({ ...room, agentId })

const agentsByRoom = new Map<string, readonly string[] | "hidden" | "one hidden" | "loading" | "gone">([
  [`${kernelA}/s1`, ["mara", "scout"]],
  [`${kernelB}/s1`, ["rex"]],
  [`${kernelA}/empty`, []],
  [`${kernelA}/all-hidden`, "hidden"],
  [`${kernelA}/one-hidden`, "one hidden"],
  [`${kernelA}/loading`, "loading"],
  [`${kernelA}/deleted-room`, "gone"],
])
const roomAgents = (room: RoomRef) => agentsByRoom.get(`${room.kernelId}/${room.sessionId}`)

const none: PromptContext = { explicit: null, carried: null, window: null }

const vectors: readonly { readonly name: string; readonly context: PromptContext; readonly target: PromptTarget }[] = [
  {
    name: "an explicit agent wins over the carried agent and the focused window",
    context: { explicit: { kind: "agent", agent: agent(roomB, "rex") }, carried: agent(roomA, "mara"), window: { kind: "room", room: roomA, activeAgentId: "scout" } },
    target: { kind: "agent", agent: agent(roomB, "rex"), source: "explicit" },
  },
  {
    name: "an explicit agent wins even in a program window",
    context: { ...none, explicit: { kind: "agent", agent: agent(roomA, "scout") }, window: { kind: "program", name: "Vault" } },
    target: { kind: "agent", agent: agent(roomA, "scout"), source: "explicit" },
  },
  {
    name: "an explicit Workflow node wins",
    context: { ...none, explicit: { kind: "workflowNode", node: { ...roomA, nodeId: "n1" } }, window: { kind: "room", room: roomA, activeAgentId: "mara" } },
    target: { kind: "workflowNode", node: { ...roomA, nodeId: "n1" } },
  },
  {
    name: "an explicit new Room wins and keeps the chosen kernel",
    context: { ...none, explicit: { kind: "newRoom", kernelId: kernelB }, window: { kind: "room", room: roomA, activeAgentId: "mara" } },
    target: { kind: "newRoom", kernelId: kernelB },
  },
  {
    name: "the carried agent follows the Prompt bar into another window",
    context: { ...none, carried: agent(roomA, "scout"), window: { kind: "room", room: roomB, activeAgentId: "rex" } },
    target: { kind: "agent", agent: agent(roomA, "scout"), source: "carried" },
  },
  {
    name: "a carried agent that left its Room no longer steers the bar",
    context: { ...none, carried: agent(roomA, "gone"), window: { kind: "room", room: roomB, activeAgentId: "rex" } },
    target: { kind: "agent", agent: agent(roomB, "rex"), source: "window" },
  },
  {
    name: "a carried agent whose kernel is offline no longer steers the bar",
    context: { ...none, carried: agent(offline, "ghost"), window: { kind: "room", room: roomA, activeAgentId: "mara" } },
    target: { kind: "agent", agent: agent(roomA, "mara"), source: "window" },
  },
  {
    name: "the agent this client focused in the Room is the target",
    context: { ...none, window: { kind: "room", room: roomA, activeAgentId: "scout" } },
    target: { kind: "agent", agent: agent(roomA, "scout"), source: "window" },
  },
  {
    name: "no agent focused here: the Room's first agent, named explicitly",
    context: { ...none, window: { kind: "room", room: roomA, activeAgentId: null } },
    target: { kind: "roomDefault", agent: agent(roomA, "mara") },
  },
  {
    name: "a selected agent stays the target until the person changes it",
    context: { ...none, window: { kind: "room", room: roomA, activeAgentId: "gone" } },
    target: { kind: "agent", agent: agent(roomA, "gone"), source: "window" },
  },
  {
    name: "a Room with no agent has no target",
    context: { ...none, window: { kind: "room", room: empty, activeAgentId: null } },
    target: { kind: "none", reason: "This Room has no agent yet. Add one to start." },
  },
  {
    name: "a Room whose agents are all hidden says so, not that it has none",
    context: { ...none, window: { kind: "room", room: allHidden, activeAgentId: null } },
    target: { kind: "none", reason: "Agents hidden. Unhide one to write to it." },
  },
  {
    name: "a Room whose only agent is hidden says it in the singular",
    context: { ...none, window: { kind: "room", room: oneHidden, activeAgentId: null } },
    target: { kind: "none", reason: "Agent hidden. Unhide it to write to it." },
  },
  {
    name: "a Room whose kernel is not reachable has no target",
    context: { ...none, window: { kind: "room", room: offline, activeAgentId: "ghost" } },
    target: { kind: "none", reason: "This Room is not loaded. Its machine may be offline." },
  },
  {
    name: "UX-COLD-OPEN a Room whose kernel is still sending its Room list is loading, not offline",
    context: { ...none, window: { kind: "room", room: loading, activeAgentId: "load" } },
    target: { kind: "none", reason: "This Room is loading." },
  },
  {
    name: "UX-COLD-OPEN a carried agent of a Room still loading is not taken as present",
    context: { ...none, carried: agent(loading, "load") },
    target: { kind: "newRoom", kernelId: null },
  },
  {
    name: "a selected Workflow node is steered",
    context: { ...none, window: { kind: "workflow", room: roomA, selectedNodeId: "n2" } },
    target: { kind: "workflowNode", node: { ...roomA, nodeId: "n2" } },
  },
  {
    name: "a Workflow window with no node selected has no target",
    context: { ...none, window: { kind: "workflow", room: roomA, selectedNodeId: null } },
    target: { kind: "none", reason: "Select a node of the Workflow to steer it." },
  },
  {
    name: "a program window starts a new Room",
    context: { ...none, window: { kind: "program", name: "Settings" } },
    target: { kind: "newRoom", kernelId: null },
  },
  {
    name: "a carried agent wins over a program window",
    context: { ...none, carried: agent(roomA, "scout"), window: { kind: "program", name: "Notification center" } },
    target: { kind: "agent", agent: agent(roomA, "scout"), source: "carried" },
  },
  {
    name: "an empty Desk opens the New Room flow",
    context: none,
    target: { kind: "newRoom", kernelId: null },
  },
]

test("an empty Desk keeps the agent this browser last focused", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(roomA, "scout") }, roomAgents), { kind: "agent", agent: agent(roomA, "scout"), source: "remembered" })
})

test("an empty Desk opens the New Room flow when the remembered agent is gone", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(roomA, "deleted") }, roomAgents), { kind: "newRoom", kernelId: null })
})

test("an empty Desk opens the New Room flow when the remembered Room was deleted or archived", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(deletedRoom, "scout") }, roomAgents), { kind: "newRoom", kernelId: null })
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(allHidden, "scout") }, roomAgents), { kind: "newRoom", kernelId: null })
})

test("an empty Desk with a remembered agent waits for its Room instead of showing New Room", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(loading, "x") }, roomAgents), { kind: "none", reason: "This Room is loading." })
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(offline, "x") }, roomAgents), { kind: "none", reason: "This Room is not loaded. Its machine may be offline." })
})

test("a focused window and the carried agent win over the remembered agent", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(roomA, "scout"), window: { kind: "room", room: roomB, activeAgentId: "rex" } }, roomAgents), { kind: "agent", agent: agent(roomB, "rex"), source: "window" })
  assert.deepEqual(resolvePromptTarget({ ...none, remembered: agent(roomA, "scout"), carried: agent(roomA, "mara") }, roomAgents), { kind: "agent", agent: agent(roomA, "mara"), source: "carried" })
})

for (const vector of vectors) {
  test(vector.name, () => {
    assert.deepEqual(resolvePromptTarget(vector.context, roomAgents), vector.target)
  })
}

test("only the focused Room is asked for its agents", () => {
  const asked: RoomRef[] = []
  resolvePromptTarget({ ...none, window: { kind: "room", room: roomA, activeAgentId: null } }, room => {
    asked.push(room)
    return roomAgents(room)
  })
  assert.deepEqual(asked, [roomA])
})


test("MP-08 an agent selected before the Navigator lists it never redirects to the first agent", () => {
  assert.deepEqual(resolvePromptTarget({ ...none, window: { kind: "room", room: roomA, activeAgentId: "new-agent" } }, roomAgents), {
    kind: "agent", agent: agent(roomA, "new-agent"), source: "window",
  })
})

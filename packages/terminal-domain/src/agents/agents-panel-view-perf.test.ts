// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { agentsPanelView, narrowFilters } from "./agents-panel-view.js"
import type { PersonAgentRow, PersonAgents } from "./person-agents.js"

test("agentsPanelView buckets rows by section in O(H + A) instead of O(H * A)", () => {
  const roomCount = 50
  const agentCount = 100
  let roomIdReads = 0
  const kernelId = "k-1" as KernelId

  const rooms = Array.from({ length: roomCount }, (_, i) => ({
    kernel_id: kernelId,
    room_id: `r-${i}`,
    name: `Room ${i}`,
    project_id: `p-${i % 10}`,
  }))
  const projects = Array.from({ length: 10 }, (_, i) => ({
    kernel_id: kernelId,
    id: `p-${i}`,
    name: `Project ${i}`,
  }))
  const rows: PersonAgentRow[] = Array.from({ length: agentCount }, (_, i) => {
    const roomId = `r-${i % roomCount}`
    const row = {
      kernel_id: kernelId,
      agent_id: `a-${i}`,
      name: `Agent ${i}`,
      status: "working" as const,
      provider: "claude",
      worktree: null,
      machine: "Studio",
      project: { id: `p-${i % 10}`, name: `Project ${i % 10}` },
      room_name: `Room ${i % roomCount}`,
      activity_line: null,
      last_said: null,
      last_active_ms: 1000 + i,
      hidden: false,
      unreachable: false,
    }
    Object.defineProperty(row, "room_id", {
      enumerable: true,
      get() { roomIdReads += 1; return roomId },
    })
    return row as unknown as PersonAgentRow
  })
  const totals = { working: agentCount, waiting: 0, blocked: 0, done: 0, idle: 0 }
  const agents: PersonAgents = {
    rows,
    totals,
    groups: { machines: [{ id: kernelId, name: "Studio" }], projects, rooms },
  }

  const view = agentsPanelView(agents, { machines: [], projects: [], rooms: [] }, "room", { query: "", hits: new Map() })
  assert.equal(view.sections.length, roomCount)
  assert.equal(view.sections[0]?.rows.length, 2)
  assert.ok(roomIdReads <= agentCount * 4, `expected <= ${agentCount * 4} row.room_id reads (O(H + A)), got ${roomIdReads}`)

  const narrowed = narrowFilters(agents, {
    machines: [kernelId],
    projects: projects.map(p => `${kernelId}/${p.id}`),
    rooms: rooms.map(r => `${kernelId}/${r.room_id}`),
  })
  assert.equal(narrowed.projects.length, 10)
  assert.equal(narrowed.rooms.length, roomCount)
})

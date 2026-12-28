// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { readRoomAudit } from "./room-audit-reader.js"

test("row 2994: readRoomAudit pages beyond the first 100 Rooms to find an older Room's agents", async () => {
  const firstPageSessions = Array.from({ length: 100 }, (_, i) => ({ id: `r-${i}`, status: "Active", directory: "/work", agents: [] }))
  const targetRoom = {
    id: "r-105",
    status: "Active",
    directory: "/work/older",
    agents: [{ id: "agent-older", agent_ref: "ref-older", alias: "older" }],
  }
  const sent: string[] = []
  const link = {
    send: async <T>(request: Record<string, unknown>): Promise<T> => {
      const name = Object.keys(request)[0]!
      sent.push(name)
      if (name === "GetRoomListSnapshot") {
        return {
          RoomListSnapshot: {
            snapshot: {
              schema_version: 14,
              inventory_version: "v1",
              structural_version: "s1",
              activity_revision: "a1",
              sessions: firstPageSessions,
              sessions_total: 101,
              sessions_next_cursor: "page-2",
            },
          },
        } as T
      }
      if (name === "ListRoomListSessions") {
        return {
          RoomListSessionsListed: {
            page: { sessions: [targetRoom], total: 101, next_cursor: null },
          },
        } as T
      }
      if (name === "ListHomeExtensionAudit") {
        return { HomeExtensionAuditListed: { events: [] } } as T
      }
      throw new Error(`unexpected ${name}`)
    },
  }
  const refs = new Map<string, string>()
  const result = await readRoomAudit(link as never, "r-105", ["agent-older"], refs)
  assert.deepEqual(result.problems, {})
  assert.equal(refs.get("agent-older"), "ref-older")
  assert.ok(sent.includes("ListRoomListSessions"), "must page beyond the first snapshot page")
})

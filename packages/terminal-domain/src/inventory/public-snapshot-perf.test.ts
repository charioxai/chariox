// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  inventorySnapshotSupported,
  publicSnapshotSchemaVersion,
  readCompletePublicSnapshot,
} from "./public-snapshot.js"

test("inventorySnapshotSupported and readCompletePublicSnapshot avoid Array.includes and .map() tuple allocations", async () => {
  const origIncludes = Array.prototype.includes
  const origMap = Array.prototype.map
  let includesCalls = 0
  let mapCalls = 0

  Array.prototype.includes = function includesWrap<T>(this: T[], value: T, fromIndex?: number): boolean {
    includesCalls += 1
    return origIncludes.call(this, value, fromIndex)
  } as typeof Array.prototype.includes
  Array.prototype.map = function mapWrap<T, U>(this: T[], cb: (v: T, i: number, a: T[]) => U, thisArg?: unknown): U[] {
    mapCalls += 1
    return origMap.call(this, cb, thisArg) as U[]
  } as typeof Array.prototype.map

  try {
    assert.equal(
      inventorySnapshotSupported({
        schema_version: publicSnapshotSchemaVersion,
        inventory_version: "1",
        structural_version: "1",
        activity_revision: "1",
        sessions: [],
      }),
      true,
    )
    assert.equal(includesCalls, 0, "inventorySnapshotSupported must check schema versions directly without Array.includes")

    const reading = await readCompletePublicSnapshot({
      send: async <T>(req: Record<string, unknown>): Promise<T> => {
        if ("GetRoomListSnapshot" in req) {
          return {
            RoomListSnapshot: {
              snapshot: {
                schema_version: publicSnapshotSchemaVersion,
                inventory_version: "v1",
                structural_version: "s1",
                activity_revision: "a1",
                sessions: [{ id: "room-1", status: "Active" }],
                sessions_total: 2,
                sessions_next_cursor: "page-2",
              },
            },
          } as T
        }
        return {
          RoomListSessionsListed: {
            page: {
              sessions: [{ id: "room-2", status: "Active" }],
              next_cursor: null,
              total: 2,
            },
          },
        } as T
      },
    })

    assert.equal(reading.kind, "snapshot")
    assert.equal(reading.snapshot.sessions.length, 2)
    assert.equal(mapCalls, 0, "readCompletePublicSnapshot must seed its session Map directly without .map() tuples")
  } finally {
    Array.prototype.includes = origIncludes
    Array.prototype.map = origMap
  }
})

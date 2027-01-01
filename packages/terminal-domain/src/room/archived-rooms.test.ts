// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { listLiveRoomIds } from "./archived-rooms.js"
import type { KernelId } from "../platform/kernel-link.js"

const testKernelId = "k1" as KernelId

test("row 3210: listLiveRoomIds paginates ListRoomListSessions instead of calling unpaged ListSessions", async () => {
  const requests: Record<string, unknown>[] = []
  const navigator = {
    requestKernel: async (_k: KernelId, request: Record<string, unknown>) => {
      requests.push(request)
      if ("ListSessions" in request) {
        throw new Error("reply_too_large: must not call unpaged ListSessions")
      }
      if ("ListRoomListSessions" in request) {
        const cursor = (request.ListRoomListSessions as { cursor?: string | null }).cursor ?? null
        if (cursor === null) {
          return {
            RoomListSessionsListed: {
              page: {
                sessions: [
                  { id: "r-live-1", status: "Active" },
                  { id: "r-ended", status: "Ended" },
                ],
                total: 3,
                next_cursor: "page-2",
              },
            },
          }
        }
        return {
          RoomListSessionsListed: {
            page: {
              sessions: [{ id: "r-live-2", status: "Parked" }],
              total: 3,
              next_cursor: null,
            },
          },
        }
      }
      throw new Error(`unexpected request: ${Object.keys(request).join(",")}`)
    },
  }

  const ids = await listLiveRoomIds(navigator, testKernelId)
  assert.ok(ids !== null, "listLiveRoomIds must succeed via paginated ListRoomListSessions")
  assert.deepEqual([...ids!].sort(), ["r-live-1", "r-live-2"])
  assert.equal(requests.filter(r => "ListSessions" in r).length, 0)
  assert.equal(requests.filter(r => "ListRoomListSessions" in r).length, 2)
})

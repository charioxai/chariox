// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { roomCatalogViews, roomOpenViews } from "./room-catalog.js"
import type { WindowTab } from "./window-tabs.js"

test("UT-01 the Terminal is a Room view, offered right after the Browser, and opened views keep catalog order", () => {
  assert.deepEqual(roomCatalogViews.slice(0, 3), ["browser", "terminal", "files"])
  const tab = { id: "t", title: "Room", kind: "room", openViews: ["slices", "terminal", "browser"] } as WindowTab
  assert.deepEqual(roomOpenViews(tab), ["browser", "terminal", "slices"])
})

test("row 2206: Room catalog offers only views implemented in RoomWindow (no vault or notifications placeholder)", () => {
  assert.equal((roomCatalogViews as readonly string[]).includes("vault"), false, "vault is not offered in Room Open menu")
  assert.equal((roomCatalogViews as readonly string[]).includes("notifications"), false, "notifications is not offered in Room Open menu")
  const tab = { id: "t", title: "Room", kind: "room", openViews: ["vault", "notifications", "history", "browser"] } as WindowTab
  assert.deepEqual(roomOpenViews(tab), ["browser", "history"], "saved vault/notifications ids are ignored")
})

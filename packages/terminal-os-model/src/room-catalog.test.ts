// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { roomCatalogViews, roomOpenViews } from "./room-catalog.js"
import type { WindowTab } from "./window-tabs.js"

test("UT-01 the Terminal is a Room view, offered right after the Browser, and opened views keep catalog order", () => {
  assert.deepEqual(roomCatalogViews.slice(0, 3), ["browser", "terminal", "files"])
  const tab = { id: "t", title: "Room", kind: "room", openViews: ["vault", "terminal", "browser"] } as WindowTab
  assert.deepEqual(roomOpenViews(tab), ["browser", "terminal", "vault"])
})

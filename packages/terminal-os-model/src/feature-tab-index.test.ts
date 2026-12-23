// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { matchingServiceTabs } from "./feature-tab-index.js"

test("sidebar functionality includes every matching tab across frames and desks", () => {
  const room = (id: string) => ({ id, kind: "room", title: id })
  const desks = [
    {
      id: "desk-a",
      windows: [
        { id: "group", tabs: [room("room-a"), room("room-b"), { id: "flow", kind: "workflow" }] },
        room("room-c"),
      ],
    },
    { id: "desk-b", windows: [room("room-d")] },
  ]

  assert.deepEqual(
    matchingServiceTabs(desks, "room").map(({ desk, frame, tab }) => [desk.id, frame.id, tab.id]),
    [
      ["desk-a", "group", "room-a"],
      ["desk-a", "group", "room-b"],
      ["desk-a", "room-c", "room-c"],
      ["desk-b", "room-d", "room-d"],
    ],
  )
})

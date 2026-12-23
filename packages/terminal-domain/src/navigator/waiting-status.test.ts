// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { kernelId } from "./test-support.js"
import { roomSummary } from "./rooms-store.js"
import type { InventorySessionSource } from "../inventory/public-snapshot.js"

// The kernel marks an agent that has armed waits or events; the Sidebar and the Desktop draw it orange.
const room = (...activities: Record<string, unknown>[]) => ({ id: "r", agents: activities.map((activity, index) => ({ id: `a${index}`, activity })) }) as unknown as InventorySessionSource

test("a Room whose agents wait is waiting, below working and unread completion", () => {
  assert.equal(roomSummary(kernelId("k"), room({ waiting: true })).status, "waiting")
  assert.equal(roomSummary(kernelId("k"), room({ waiting: true }, { unread_idle_output: true })).status, "unread")
  assert.equal(roomSummary(kernelId("k"), room({ waiting: true }, { working: true })).status, "working")
  assert.equal(roomSummary(kernelId("k"), room({ waiting: false })).status, "idle")
})

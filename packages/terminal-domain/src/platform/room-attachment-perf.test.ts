// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { FakeLink, kernelId, settle } from "../navigator/test-support.js"
import type { KernelEventRecord } from "./kernel-link.js"
import { holdRoomAttachment } from "./room-attachment.js"

test("holdRoomAttachment short-circuits on unrelated event types before reading source or session_id", async () => {
  const link = new FakeLink(kernelId("k"))
  link.statusValue = { state: "ready", protocol: 1006 }
  link.answer = request => {
    if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "att-1" } } }
    return {}
  }

  const held = holdRoomAttachment(link, "room-1", { client: "room-view", watched: () => {} })
  await settle()
  assert.equal(held.attachmentId, "att-1")

  let sourceReads = 0
  let sessionIdReads = 0
  const source = {
    roomId: "room-1",
    get attachmentId() {
      sourceReads += 1
      return "att-1"
    },
  }
  const noiseEvent = {
    event: "terminal_output",
    get session_id() {
      sessionIdReads += 1
      return "room-1"
    },
  } as unknown as KernelEventRecord

  for (let i = 0; i < 50; i += 1) {
    link.emit(noiseEvent, source)
  }

  assert.equal(sourceReads, 0)
  assert.equal(sessionIdReads, 0)

  await held.release()
})

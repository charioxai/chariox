// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { FakeLink, kernelId, manualTimers, settle } from "../navigator/test-support.js"
import { holdRoomAttachment } from "./room-attachment.js"
import { KernelRefusal, type KernelEventRecord } from "./kernel-link.js"

for (const message of ["target daemon is not connected to relay", "Reconnecting to the machine…", "invalid attachment response"]) {
  test(`a Room attachment retries and logs only an unexpected failure: ${message}`, async t => {
    const link = new FakeLink(kernelId("k"))
    link.statusValue = { state: "ready", protocol: 1006 }
    const timers = manualTimers()
    let failing = true, watched = 0
    link.answer = request => {
      if ("AttachToSession" in request) {
        if (failing) throw new Error(message)
        return { SessionAttached: { attachment: { id: "recovered" } } }
      }
      return {}
    }
    const warnings: unknown[][] = []
    t.mock.method(console, "warn", (...args: unknown[]) => { warnings.push(args) })
    const held = holdRoomAttachment(link, "r", { client: "person-cards", timers: { after: timers.schedule }, watched: () => { watched++ } })
    await settle()
    assert.equal(warnings.length, message === "invalid attachment response" ? 1 : 0)
    assert.equal(held.attachmentId, null)
    assert.deepEqual(timers.delays(), [1000])
    failing = false
    timers.fire()
    await settle()
    assert.equal(held.attachmentId, "recovered")
    assert.equal(watched, 1)
    await held.release()
  })
}

for (const message of ["target daemon is not connected to relay", "kernel client closed", "invalid cleanup response"]) {
  test(`releasing a Room during recovery logs only an unexpected cleanup failure: ${message}`, async t => {
    const link = new FakeLink(kernelId("k"))
    link.statusValue = { state: "ready", protocol: 1006 }
    link.answer = request => {
      if ("AttachToSession" in request) return { SessionAttached: { attachment: { id: "a" } } }
      if ("DetachFromSession" in request) throw new Error(message)
      return {}
    }
    const warnings: unknown[][] = []
    t.mock.method(console, "warn", (...args: unknown[]) => { warnings.push(args) })
    const held = holdRoomAttachment(link, "r", { client: "person-cards", watched: () => {} })
    for (let i = 0; i < 20; i++) await Promise.resolve()
    assert.equal(held.attachmentId, "a")
    await held.release()
    assert.equal(warnings.length, message === "invalid cleanup response" ? 1 : 0)
    assert.ok(link.requests.some(request => "DetachFromSession" in request), "cleanup was attempted")
  })
}

// A restarted kernel retires its attachments while the browser's control connection stays up: the event lane's resubscribe is
// refused for good, and the Room's shared attachment must be made again, or every view of the Room loses its output.
test("a Room attachment the kernel refused for good is made again while the control link stays ready", async () => {
  const link = new FakeLink(kernelId("k"))
  link.statusValue = { state: "ready", protocol: 1006 }
  let made = 0
  link.answer = request => "AttachToSession" in request ? { SessionAttached: { attachment: { id: `a${++made}` } } } : {}
  let watched = 0
  const held = holdRoomAttachment(link, "r", { client: "person-cards", terminalOutput: true, watched: () => { watched++ } })
  await settle()
  assert.equal(held.attachmentId, "a1")
  link.emit({ event: "transport_closed", session_id: "r", message: "carrier lost", recoverable: true } as unknown as KernelEventRecord, { attachmentId: "a1" })
  link.emit({ event: "transport_closed", session_id: "r", message: "another attachment", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "other" })
  await settle()
  assert.equal(held.attachmentId, "a1", "a carrier loss that can be renewed keeps the attachment")
  link.emit({ event: "transport_closed", session_id: "r", message: "attachment `a1` was not found", recoverable: false } as unknown as KernelEventRecord, { attachmentId: "a1" })
  await settle()
  assert.equal(held.attachmentId, "a2", "a definitive rejection makes a replacement")
  assert.equal(watched, 2)
  assert.deepEqual([...link.subscriptions], ["a2"], "the replacement is the watched one")
  await held.release()
})

test("row 1428: holdRoomAttachment re-attaches when watchSession rejects with attachment_not_found instead of giving up", async () => {
  const link = new FakeLink(kernelId("k"))
  link.statusValue = { state: "ready", protocol: 1041 }
  const timers = manualTimers()
  let made = 0
  const watchedIds: string[] = []
  link.answer = request => "AttachToSession" in request ? { SessionAttached: { attachment: { id: `a${++made}` } } } : {}
  const origWatch = link.watchSession.bind(link)
  link.watchSession = async (roomId: string, attachmentId: string) => {
    watchedIds.push(attachmentId)
    if (attachmentId === "a1") {
      throw Object.assign(new KernelRefusal("attachment `a1` was not found"), { code: "attachment_not_found", retryable: false })
    }
    await origWatch(roomId, attachmentId)
  }
  let watched = 0
  const held = holdRoomAttachment(link, "r", { client: "page-terminal", terminalOutput: true, timers: { after: timers.schedule }, watched: () => { watched++ } })
  await settle()
  assert.equal(held.attachmentId, null, "stale attachment is cleared after attachment_not_found")
  assert.ok(timers.delays().length === 1, "re-attach must be scheduled instead of abandoned as a permanent refusal")
  timers.fire()
  await settle()
  assert.equal(held.attachmentId, "a2")
  assert.equal(watched, 1)
  assert.deepEqual(watchedIds, ["a1", "a2"])
  await held.release()
})

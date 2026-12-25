// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { FakeLink, kernelId, settle } from "../navigator/test-support.js"
import { shareKernelLinks } from "./shared-kernel-links.js"

function setup() {
  const link = new FakeLink(kernelId("k1"))
  const gates: ((value: unknown) => void)[] = []
  link.answer = request => "CreateSession" in request ? { created: true } : new Promise(resolve => { gates.push(resolve) })
  const open = shareKernelLinks(() => link)
  return { link, gates, open }
}
const state = (roomId: string) => ({ GetSessionState: { session_id: roomId } })

test("UX-REQUEST-STORM views asking for the same read in the same moment share one request", async () => {
  const { link, gates, open } = setup()
  const [room, workflows] = [open(kernelId("k1")), open(kernelId("k1"))]
  const answers = Promise.all([room.send(state("r1")), workflows.send(state("r1")), room.send(state("r2"))])
  assert.equal(link.requests.length, 2, "one request per different read")
  for (const gate of gates) gate({ ok: true })
  assert.deepEqual(await answers, [{ ok: true }, { ok: true }, { ok: true }])
})

test("UX-REQUEST-STORM a read asked for after the moment of one in flight is its own read, so the latest answer is never held back", async () => {
  const { link, gates, open } = setup()
  const view = open(kernelId("k1"))
  const first = view.send(state("r1"))
  await settle()
  const later = view.send(state("r1"))
  await settle()
  assert.equal(link.requests.length, 2, "the answer in flight may predate what the newer ask needs, and waiting for it would only delay the newer one")
  gates[1]!({ n: 2 })
  assert.deepEqual(await later, { n: 2 })
  gates[0]!({ n: 1 })
  assert.deepEqual(await first, { n: 1 })
  const again = view.send(state("r1"))
  await settle()
  assert.equal(link.requests.length, 3, "nothing is remembered once the reads are done")
  gates[2]!({}); await again
})

test("UX-REQUEST-STORM a failed read fails everyone who shared it, and the next ask starts fresh", async () => {
  const { link, gates, open } = setup()
  const view = open(kernelId("k1"))
  link.answer = () => Promise.reject(new Error("kernel request timed out"))
  await assert.rejects(Promise.all([view.send(state("r1")), view.send(state("r1"))]), /timed out/)
  link.answer = () => new Promise(resolve => { gates.push(resolve) })
  const again = view.send(state("r1"))
  gates[0]!({ ok: true })
  assert.deepEqual(await again, { ok: true })
})

test("UX-REQUEST-STORM a request that changes something is never shared", async () => {
  const { link, open } = setup()
  const view = open(kernelId("k1"))
  await Promise.all([view.send({ CreateSession: {} }), view.send({ CreateSession: {} })])
  assert.equal(link.requests.length, 2)
})

function clocked() {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 572 }
  let time = 10_000
  let tick = () => {}
  const failProbe: ((error: Error) => void)[] = []
  link.answer = request => "GetDaemonHealth" in request ? new Promise((resolve, reject) => { failProbe.push(reject); answerProbe.push(resolve) }) : {}
  const answerProbe: ((value: unknown) => void)[] = []
  const liveness = { quietMs: 1_000, answerMs: 1_000, tickMs: 250, now: () => time, every: (run: () => void) => { tick = run; return () => {} } }
  const view = shareKernelLinks(() => link, liveness)(kernelId("k1"))
  const seen: string[] = []
  view.onStatus(status => seen.push(status.state === "reconnecting" ? `reconnecting since ${status.since}` : status.state))
  const advance = async (ms: number) => { for (let spent = 0; spent < ms; spent += 250) { time += 250; tick(); await settle() } }
  return { link, view, seen, advance, failProbe, answerProbe, probes: () => link.requests.filter(request => "GetDaemonHealth" in request).length }
}

test("UX-RECONNECT-STATUS a link that says nothing and does not answer is reconnecting, from the last time it was heard, within 3 s", async () => {
  const h = clocked()
  await h.advance(1_250)
  assert.equal(h.probes(), 1, "a quiet link is asked once")
  assert.equal(h.view.status().state, "ready", "not yet: it still has time to answer")
  await h.advance(1_000)
  h.failProbe[0]!(new Error("kernel request timed out"))
  await settle()
  assert.equal(h.view.status().state, "reconnecting")
  assert.deepEqual(h.seen, ["reconnecting since 10000"])
  assert.equal(h.probes(), 1, "no second question while the first is open")
})

test("UX-RECONNECT-STATUS a link already found silent is asked again every tick, so the first answer after the cut ends the state within a tick", async () => {
  const h = clocked()
  await h.advance(1_250)
  h.failProbe[0]!(new Error("kernel request timed out"))
  await settle()
  assert.equal(h.view.status().state, "reconnecting")
  await h.advance(250)
  await h.advance(250)
  assert.equal(h.probes(), 3, "one new question per tick while the earlier ones are open")
  h.answerProbe[2]!({ DaemonHealth: {} })
  await settle()
  assert.equal(h.view.status().state, "ready")
})

test("UX-RECONNECT-STATUS the first frame that arrives again ends the reconnecting state", async () => {
  const h = clocked()
  await h.advance(1_250)
  h.failProbe[0]!(new Error("kernel request timed out"))
  await settle()
  h.link.emit({ event: "heartbeat" } as never)
  assert.equal(h.view.status().state, "ready")
  assert.deepEqual(h.seen, ["reconnecting since 10000", "ready"])
})

test("transport notifications do not count as a kernel answering a health check", async () => {
  for (const event of ["transport_closed", "transport_resumed", "transport_reconnect_completed", "display_transport_lost"]) {
    const h = clocked()
    try {
      await h.advance(1_250)
      h.link.emit({ event } as never)
      h.failProbe[0]!(new Error("kernel request timed out"))
      await settle()
      assert.equal(h.view.status().state, "reconnecting", event)
    } finally { await h.view.close() }
  }
})

test("UX-RECONNECT-STATUS a failed question is ignored once an event proved the link alive while it was open", async () => {
  const h = clocked()
  await h.advance(1_250)
  h.link.emit({ event: "heartbeat" } as never)
  h.failProbe[0]!(new Error("kernel request timed out"))
  await settle()
  assert.equal(h.view.status().state, "ready")
  assert.deepEqual(h.seen, [])
})

test("UX-RECONNECT-STATUS a failed question is ignored once the transport recovered while it was open", async () => {
  const h = clocked()
  await h.advance(1_250)
  h.link.setStatus({ state: "reconnecting", reason: "relay lost" })
  h.link.setStatus({ state: "ready", protocol: 572 })
  h.failProbe[0]!(new Error("kernel request timed out"))
  await settle()
  assert.equal(h.view.status().state, "ready")
  assert.deepEqual(h.seen, ["reconnecting since undefined", "ready"])
})

test("UX-RECONNECT-STATUS heartbeats keep a quiet link from being asked, and an answer to the question changes nothing", async () => {
  const h = clocked()
  for (let second = 0; second < 8; second++) { await h.advance(750); h.link.emit({ event: "heartbeat" } as never) }
  assert.equal(h.probes(), 0)
  await h.advance(1_250)
  h.answerProbe[0]!({ DaemonHealth: {} })
  await settle()
  assert.deepEqual(h.seen, [])
})

test("repeated failed health probes retire a silent transport and the next lease opens a replacement", async () => {
  const id = kernelId("silent")
  const old = new FakeLink(id), replacement = new FakeLink(id)
  old.setStatus({ state: "ready", protocol: 636 })
  const failures: ((error: Error) => void)[] = []
  old.answer = () => new Promise((_resolve, reject) => { failures.push(reject) })
  let tick = () => {}, now = 0, opens = 0
  const open = shareKernelLinks(() => opens++ === 0 ? old : replacement, { quietMs: 1_000, answerMs: 1_000, tickMs: 250, now: () => now, every: run => { tick = run; return () => {} } })
  const first = open(id)
  const statuses: string[] = []
  first.onStatus(status => statuses.push(status.state))
  for (let i = 0; i < 3; i++) {
    now += 1_250; tick(); await settle()
    failures[i]!(new Error("health check did not answer")); await settle()
  }
  assert.equal(first.status().state, "reconnecting", "three overlapping failures cannot retire a short interruption")
  now = 30_000; tick(); await settle()
  assert.equal(first.status().state, "unreachable")
  assert.ok(statuses.includes("unreachable"), "the deadline must notify holders even when every probe already failed")
  const second = open(id)
  assert.equal(opens, 2)
  assert.equal(old.closed, true)
  replacement.setStatus({ state: "ready", protocol: 636 })
  assert.equal(second.status().state, "ready")
  await first.close(); await second.close()
})


test("TR-11 five page consumers share one terminal stream while keeping their own Room events", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1012 }
  let attachment = 0
  link.answer = request => "AttachToSession" in request ? { SessionAttached: { attachment: { id: `bytes-${++attachment}` } } } : {}
  const watches: { room: string; id: string; terminal: boolean }[] = []
  link.watchSession = async (room: string, id: string, options?: { readonly terminalOutput?: boolean }) => {
    watches.push({ room, id, terminal: options?.terminalOutput !== false }); link.subscriptions.add(id)
  }
  const open = shareKernelLinks(() => link)
  const views = Array.from({ length: 5 }, () => open(kernelId("k1")))
  const seen = views.map(() => [] as string[])
  views.forEach((view, index) => view.onEvent(event => seen[index]!.push(event.event)))
  await Promise.all(views.map((view, index) => view.watchSession("r1", `view-${index}`)))
  await settle()
  assert.equal(watches.filter(watch => watch.terminal).length, 1, "one full byte stream crosses the relay")
  assert.equal(watches.filter(watch => !watch.terminal).length, 5, "view state/lifecycle subscriptions remain independent")
  const bytes = watches.find(watch => watch.terminal)!.id
  link.emit({ event: "terminal_output" }, { attachmentId: bytes })
  const unavailable = { event: "session_unavailable", session_id: "r1" }
  link.emit(unavailable, { attachmentId: "view-0" })
  assert.deepEqual(seen, [["terminal_output", "session_unavailable"], ...Array.from({ length: 4 }, () => ["terminal_output"])])
  await views[0]!.unwatchSession("r1", "view-0")
  await views[0]!.close()
  assert.ok(link.subscriptions.has(bytes), "the other four views still own the byte stream")
  for (let index = 1; index < views.length; index++) {
    await views[index]!.unwatchSession("r1", `view-${index}`)
    await views[index]!.close()
  }
  assert.ok(!link.subscriptions.has(bytes), "the last consumer releases the shared attachment")
  assert.ok(link.requests.some(request => (request.DetachFromSession as { attachment_id?: string } | undefined)?.attachment_id === bytes))
})


test("TR-11 metadata consumers retain Room state without keeping a hidden terminal stream open", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1012 }
  link.answer = request => "AttachToSession" in request ? { SessionAttached: { attachment: { id: "bytes" } } } : {}
  const open = shareKernelLinks(() => link)
  const prompt = open(kernelId("k1")), view = open(kernelId("k1"))
  await prompt.watchSession("r1", "prompt", { terminalOutput: false })
  assert.equal(link.requests.filter(request => "AttachToSession" in request).length, 0)
  await view.watchSession("r1", "view")
  await settle()
  assert.ok(link.subscriptions.has("bytes"))
  await view.unwatchSession("r1", "view")
  assert.ok(!link.subscriptions.has("bytes"), "only the prompt bar remains, so no terminal bytes cross the relay")
  assert.ok(link.subscriptions.has("prompt"), "the prompt bar keeps its independent Room state")
  await view.close(); await prompt.close()
})

test("row 1290 shared terminal stream forwards replay_gap, transport_resumed and re-attach catch-up to Room views without forwarding transport_closed", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1040 }
  let seq = 0
  link.answer = request => "AttachToSession" in request ? { SessionAttached: { attachment: { id: `bytes-${++seq}` } } } : {}
  const open = shareKernelLinks(() => link)
  const view = open(kernelId("k1"))
  const seen: { event: string; attachmentId?: string }[] = []
  view.onEvent((event, source) => seen.push({ event: event.event, ...(source ? { attachmentId: source.attachmentId } : {}) }))
  await view.watchSession("r1", "view-0")
  await settle()
  seen.length = 0

  // replay_gap and non-carrier-switch transport_resumed on page-terminal reach the Room view on its local attachmentId.
  link.emit({ event: "replay_gap", session_id: "r1" } as never, { attachmentId: "bytes-1" })
  link.emit({ event: "transport_resumed", session_id: "r1", resumed_from_event_id: 4, source: "client_reconnect" } as never, { attachmentId: "bytes-1" })
  // carrier_switch with a cursor lost nothing and is not forwarded as missed events.
  link.emit({ event: "transport_resumed", session_id: "r1", resumed_from_event_id: 5, source: "carrier_switch" } as never, { attachmentId: "bytes-1" })
  // Recoverable transport_closed on page-terminal must not mark the Room offline while session_metadata stays healthy.
  link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as never, { attachmentId: "bytes-1" })
  assert.deepEqual(seen, [
    { event: "replay_gap", attachmentId: "view-0" },
    { event: "transport_resumed", attachmentId: "view-0" },
  ])

  // Definitive loss of page-terminal causes holdRoomAttachment to re-attach as bytes-2; once watched, the Room view is told to catch up.
  seen.length = 0
  link.emit({ event: "transport_closed", session_id: "r1", recoverable: false, message: "attachment `bytes-1` was not found" } as never, { attachmentId: "bytes-1" })
  await settle()
  assert.ok(link.subscriptions.has("bytes-2"), "shared terminal attachment re-attached")
  assert.deepEqual(seen, [{ event: "transport_resumed", attachmentId: "view-0" }], "re-attached terminal stream notifies Room view to catch up")
  await view.close()
})

test("row 1362 defaultLinkLiveness sleeps until quietMs instead of polling every 250ms while healthy", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1041 }
  let intervals = 0
  let now = 1_000
  const scheduled: { at: number; run: () => void; cancelled: boolean }[] = []
  let visible = true
  const visListeners = new Set<() => void>()
  const open = shareKernelLinks(() => link, {
    quietMs: 16_000,
    answerMs: 1_250,
    tickMs: 250,
    now: () => now,
    every: () => { intervals++; return () => {} },
    after: (run, delayMs) => {
      const entry = { at: now + delayMs, run, cancelled: false }
      scheduled.push(entry)
      return () => { entry.cancelled = true }
    },
    visibility: {
      visible: () => visible,
      onChange: listener => { visListeners.add(listener); return () => visListeners.delete(listener) },
    },
  })
  const lease = open(kernelId("k1"))
  t.after(() => lease.close())

  assert.equal(intervals, 0, "must not start a 250ms setInterval when one-shot scheduling is available")
  assert.equal(scheduled.length, 1, "schedules a single liveness wakeup")
  assert.equal(scheduled[0]!.at, 17_000, "healthy idle link sleeps the full quietMs instead of 250ms")

  now = 11_000
  link.emit({ event: "heartbeat" } as never)
  now = 17_000
  scheduled[0]!.run()
  assert.equal(link.requests.length, 0, "recent heartbeat keeps the link quiet with no probe")
  assert.equal(scheduled.length, 2)
  assert.equal(scheduled[1]!.at, 27_000, "reschedules for remaining quietMs after latest heartbeat")

  visible = false
  for (const listener of visListeners) listener()
  assert.equal(scheduled[1]!.cancelled, true, "hiding the page disarms the liveness timer")
  visible = true
  now = 28_000
  let failProbe!: (error: Error) => void
  link.answer = () => new Promise((_, reject) => { failProbe = reject })
  for (const listener of visListeners) listener()
  assert.equal(link.requests.length, 1, "returning visible after quietMs probes immediately")
  assert.equal(scheduled.at(-1)!.at, 28_250, "while probing/silent, falls back to tickMs cadence")
  failProbe(new Error("timed out"))
  await settle()
  assert.equal(lease.status().state, "reconnecting")
})

test("row 2335: enforced device lock snapshot after session transport_closed does not broadcast a spurious ready status while locked", async t => {
  const id = kernelId("lock-quiet")
  const link = new FakeLink(id)
  link.setStatus({ state: "ready", protocol: 1100 })
  const open = shareKernelLinks(() => link, { quietMs: 16_000, answerMs: 1_250, tickMs: 250, now: () => 1_000, every: () => () => {} })
  const lease = open(id)
  t.after(() => lease.close())
  const statuses: string[] = []
  lease.onStatus(status => statuses.push(status.state))

  // Locking ends session subscriptions first (closeReason: "kernel subscription ended"), then heartbeats and lock=true arrive on kernel_resources.
  link.emit({ event: "transport_closed", session_id: "r1", recoverable: true, closeReason: "kernel subscription ended" } as never, { attachmentId: "att-1" })
  link.emit({ event: "heartbeat" } as never)
  link.emit({
    event: "kernel_resource_changed",
    resource: "device_area",
    params: { area: "lock" },
    revision: "lock-1",
    body: { snapshot: { data: { result: { op: "lock", lock: { locked: true, enforced_for_client: true } } } } },
  } as never)
  await settle()
  assert.deepEqual(statuses, [], "subscription_ended and lock snapshots must not broadcast ready status to trigger locked RPCs")
})

test("retiring a shared link keeps terminal needs-update and access-expired states", async t => {
  const outdated = new FakeLink(kernelId("k1"))
  outdated.statusValue = { state: "needs-update", protocol: 900 }
  const openOutdated = shareKernelLinks(() => outdated)
  const leaseOutdated = openOutdated(kernelId("k1"))
  t.after(() => leaseOutdated.close())
  const seenOutdated: string[] = []
  leaseOutdated.onStatus(status => seenOutdated.push(status.state))
  openOutdated.retire(kernelId("k1"))
  assert.deepEqual(leaseOutdated.status(), { state: "needs-update", protocol: 900 })
  assert.deepEqual(seenOutdated, ["needs-update"])

  const expired = new FakeLink(kernelId("k2"))
  expired.statusValue = { state: "access-expired", issuer: "local" }
  const openExpired = shareKernelLinks(() => expired)
  const leaseExpired = openExpired(kernelId("k2"))
  t.after(() => leaseExpired.close())
  openExpired.retire(kernelId("k2"))
  assert.deepEqual(leaseExpired.status(), { state: "access-expired", issuer: "local" })
})

test("row 2162 target-not-connected failure or transport_closed immediately marks a shared link reconnecting until the kernel answers again", async t => {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1100 }
  let now = 10_000
  const liveness = { quietMs: 16_000, answerMs: 1_250, tickMs: 250, now: () => now, every: () => () => {} }
  const observed: string[] = []
  const open = shareKernelLinks(() => link, liveness, (_id, status) => { if (status) observed.push(status.state) })
  const lease = open(kernelId("k1"))
  t.after(() => lease.close())
  await settle()
  observed.length = 0

  link.answer = () => Promise.reject(new Error("relay transport `session.view.attach` failed: target daemon is not connected to relay (code=target_not_connected retryable=true)"))
  await assert.rejects(lease.send({ AttachSessionView: { session_id: "r1" } }), /target_not_connected/)
  assert.equal(lease.status().state, "reconnecting", "must not stay ready for quietMs once the relay reports target_not_connected")
  assert.deepEqual(observed, ["reconnecting"])

  link.answer = () => ({ ok: true })
  now = 11_000
  await lease.send({ GetDaemonHealth: null })
  assert.equal(lease.status().state, "ready")
  assert.deepEqual(observed, ["reconnecting", "ready"])

  now = 12_000
  link.emit({ event: "transport_closed", message: "target daemon disconnected from relay" } as never)
  assert.equal(lease.status().state, "reconnecting", "inventory transport_closed with target-disconnected marks the link reconnecting at once")
  link.emit({ event: "heartbeat" } as never)
  assert.equal(lease.status().state, "ready", "first kernel heartbeat restores ready")
})

test("row 2368: watchRoomList on a closed lease returns a rejected Promise instead of throwing synchronously", async () => {
  const link = new FakeLink(kernelId("k1"))
  link.setStatus({ state: "ready", protocol: 1041 })
  const shared = shareKernelLinks(() => link, { quietMs: 60_000, answerMs: 5_000, tickMs: 60_000, now: () => 0, every: () => () => {} })
  const lease = shared(kernelId("k1"))
  await lease.close()
  const promise = lease.watchRoomList()
  assert.ok(promise instanceof Promise, "closed lease watchRoomList returns a Promise")
  await assert.rejects(promise, /closed/)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { uiSurfaceSentinel, type KernelEventRecord, type KernelId, type KernelLink } from "../platform/kernel-link.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { createUiSurfaceHub, UiActionFailure, type UiCall, type UiSurfaceHost } from "./ui-surface-hub.js"

const kernelId = "kernel-a" as KernelId
const identity = { name: "Mac · Chrome", kind: "desktop" as const }

function fakeLink(refuse: (request: Record<string, unknown>) => { code: string } | null = () => null) {
  const sent: Record<string, unknown>[] = []
  const handlers = new Set<(event: KernelEventRecord) => void>()
  let subscriptions = 0
  let surfaces = 0
  const link = {
    kernelId,
    async send<T>(request: Record<string, unknown>): Promise<T> {
      sent.push(request)
      const refusal = refuse(request)
      if (refusal) throw Object.assign(new Error(refusal.code), refusal)
      if ("RegisterUiSurface" in request) return { UiSurfaceRegistered: { surface_id: `uis-${++surfaces}` } } as T
      return {} as T
    },
    onEvent(handler: (event: KernelEventRecord) => void) { handlers.add(handler); return () => { handlers.delete(handler) } },
    async openUiSurface() { return `sub-${++subscriptions}` },
  } as unknown as KernelLink
  const push = (event: Record<string, unknown>) => { for (const handler of [...handlers]) handler(event as unknown as KernelEventRecord) }
  return { link, sent, push, handlerCount: () => handlers.size }
}

const settle = () => new Promise(resolve => setTimeout(resolve, 0))
const ofKind = (sent: Record<string, unknown>[], kind: string) => sent.filter(request => kind in request).map(request => request[kind] as Record<string, unknown>)
const requested = (surfaceId: string, callId: string, action = "app.open") => ({ event: "ui_action_requested", surface_id: surfaceId, call_id: callId, agent: { id: "agent-1", name: "Ada", colour: "violet" }, action, input: { app: "vault" }, deadline_ms: 20_000 })

test("registers on the UI surface subscription with the client's identity, declarations and state", async () => {
  const { link, sent } = fakeLink()
  const host: UiSurfaceHost = { declarations: async () => [{ name: "app.open" }], run: async () => null }
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host })
  hub.setState({ focused_at_ms: 5 })
  hub.retain(kernelId)
  await settle()
  const [registration] = ofKind(sent, "RegisterUiSurface")
  assert.deepEqual(registration, { subscription_request_id: "sub-1", name: "Mac · Chrome", kind: "desktop", registrations: [{ name: "app.open" }], state: { focused_at_ms: 5 } })
  hub.close()
})

test("runs a call meant for its surface and answers it; a call for another surface is not run", async () => {
  const { link, sent, push } = fakeLink()
  const runs: UiCall[] = []
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: async call => { runs.push(call); return { opened: true } } } })
  hub.retain(kernelId)
  await settle()
  push(requested("uis-other", "uic-0"))
  push(requested("uis-1", "uic-1"))
  await settle(); await settle()
  assert.deepEqual(runs.map(call => [call.callId, call.agent.name, call.agent.colour, call.action]), [["uic-1", "Ada", "violet", "app.open"]])
  assert.deepEqual(ofKind(sent, "AnswerUiAction"), [{ call_id: "uic-1", ok: true, value: { opened: true } }])
  hub.close()
})

test("a failure answers with its code; a call the kernel cancelled is aborted and never answered", async () => {
  const { link, sent, push } = fakeLink()
  let aborted = false
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: (call, signal) => call.callId === "uic-1"
    ? Promise.reject(new UiActionFailure("room_not_found", "No Room named X"))
    : new Promise((_resolve, reject) => { signal.addEventListener("abort", () => { aborted = true; reject(new Error("aborted")) }) }) } })
  hub.retain(kernelId)
  await settle()
  push(requested("uis-1", "uic-1"))
  push(requested("uis-1", "uic-2"))
  await settle()
  push({ event: "ui_action_cancelled", surface_id: "uis-1", call_id: "uic-2", code: "CANCELLED" })
  await settle(); await settle()
  assert.equal(aborted, true)
  assert.deepEqual(ofKind(sent, "AnswerUiAction"), [{ call_id: "uic-1", ok: false, code: "room_not_found", message: "No Room named X" }])
  hub.close()
})

test("a resumed subscription registers again and gives up the calls of the old surface", async () => {
  const { link, sent, push } = fakeLink()
  let aborted = 0
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: (_call, signal) => new Promise((_resolve, reject) => { signal.addEventListener("abort", () => { aborted += 1; reject(new Error("aborted")) }) }) } })
  hub.retain(kernelId)
  await settle()
  push(requested("uis-1", "uic-1"))
  await settle()
  push({ event: "transport_resumed", session_id: uiSurfaceSentinel, resumed_from_event_id: null })
  await settle(); await settle()
  assert.equal(aborted, 1)
  assert.deepEqual(ofKind(sent, "RegisterUiSurface").map(registration => registration.subscription_request_id), ["sub-1", "sub-2"])
  assert.deepEqual(ofKind(sent, "AnswerUiAction"), [])
  push(requested("uis-1", "uic-3"))
  await settle()
  assert.equal(ofKind(sent, "AnswerUiAction").length, 0, "a call for the old surface is not run")
  hub.close()
})

test("state updates carry rising revisions; an unknown surface registers again", async () => {
  let refuseUpdates = false
  const { link, sent } = fakeLink(request => refuseUpdates && "UpdateUiState" in request ? { code: "unknown_ui_surface" } : null)
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: async () => null }, stateDelayMs: 0 })
  hub.retain(kernelId)
  await settle()
  hub.setState({ focused_at_ms: 1 })
  await new Promise(resolve => setTimeout(resolve, 5))
  hub.setState({ focused_at_ms: 2 })
  await new Promise(resolve => setTimeout(resolve, 5))
  assert.deepEqual(ofKind(sent, "UpdateUiState").map(update => [update.revision, (update.state as { focused_at_ms: number }).focused_at_ms]), [[1, 1], [2, 2]])
  refuseUpdates = true
  hub.setState({ focused_at_ms: 3 })
  await new Promise(resolve => setTimeout(resolve, 5))
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 2)
  hub.close()
})

test("a refused declaration is not registered again (even across transport_resumed); other failures retry", async () => {
  const mismatch = fakeLink(request => "RegisterUiSurface" in request ? { code: "ui_action_mismatch" } : null)
  const retries: number[] = []
  const logs: string[] = []
  const hub = createUiSurfaceHub({
    openLink: () => mismatch.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { retries.push(delay); return () => {} },
    log: message => { logs.push(message) },
  })
  hub.retain(kernelId)
  await settle(); await settle()
  assert.equal(retries.length, 0)
  assert.equal(ofKind(mismatch.sent, "RegisterUiSurface").length, 1)
  assert.equal(logs.length, 1)
  // A relay resume on the same running kernel must not re-send RegisterUiSurface or spam ui_surface_register_failed.
  mismatch.push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  await settle(); await settle()
  assert.equal(ofKind(mismatch.sent, "RegisterUiSurface").length, 1)
  assert.equal(logs.length, 1)
  hub.close()
  const offline = fakeLink(request => "RegisterUiSurface" in request ? { code: "target_disconnected" } : null)
  const again = createUiSurfaceHub({ openLink: () => offline.link, identity, host: { declarations: async () => [], run: async () => null }, schedule: (_run, delay) => { retries.push(delay); return () => {} } })
  again.retain(kernelId)
  await settle(); await settle()
  assert.deepEqual(retries, [2_000])
  again.close()
})

test("the last release unregisters the surface and stops listening", async () => {
  const { link, sent, handlerCount } = fakeLink()
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: async () => null } })
  const first = hub.retain(kernelId), second = hub.retain(kernelId)
  await settle()
  first()
  assert.equal(ofKind(sent, "UnregisterUiSurface").length, 0)
  second()
  assert.deepEqual(ofKind(sent, "UnregisterUiSurface"), [{ surface_id: "uis-1" }])
  assert.equal(handlerCount(), 0)
})

test("the shell registers through the Navigator's shared kernel link, which carries the UI surface subscription", async () => {
  const { link, sent } = fakeLink()
  const shared = shareKernelLinks(() => ({ ...link, status: () => ({ state: "ready" }), onStatus: () => () => {}, close: async () => {} }) as unknown as KernelLink)
  const hub = createUiSurfaceHub({ openLink: id => shared(id), identity, host: { declarations: async () => [], run: async () => null } })
  hub.retain(kernelId)
  await settle(); await settle()
  assert.deepEqual(ofKind(sent, "RegisterUiSurface").map(registration => registration.subscription_request_id), ["sub-1"])
  hub.close()
})

test("every kernel-link lease the hub opens is closed again: on the last release, on close, and when the link carries no surface", async () => {
  const { link, sent } = fakeLink()
  let opened = 0, closed = 0
  const lease = (base: KernelLink) => () => { opened += 1; return { ...base, close: async () => { closed += 1 } } as unknown as KernelLink }
  const hub = createUiSurfaceHub({ openLink: lease(link), identity, host: { declarations: async () => [], run: async () => null } })
  for (let cycle = 0; cycle < 3; cycle += 1) {
    const release = hub.retain(kernelId)
    await settle()
    release()
    await settle()
  }
  assert.equal(ofKind(sent, "UnregisterUiSurface").length, 3)
  assert.deepEqual({ opened, closed }, { opened: 3, closed: 3 })
  hub.retain(kernelId)
  await settle()
  hub.close()
  await settle()
  assert.deepEqual({ opened, closed }, { opened: 4, closed: 4 })
  const plain = createUiSurfaceHub({ openLink: lease({ ...link, openUiSurface: undefined } as unknown as KernelLink), identity, host: { declarations: async () => [], run: async () => null } })
  plain.retain(kernelId)
  assert.deepEqual({ opened, closed }, { opened: 5, closed: 5 })
  plain.close()
})

test("a link that cannot carry a UI surface is not asked again", async () => {
  const { link } = fakeLink()
  const plain = { ...link, openUiSurface: undefined, status: () => ({ state: "ready" }), onStatus: () => () => {}, close: async () => {} } as unknown as KernelLink
  const retries: number[] = []
  const hub = createUiSurfaceHub({ openLink: () => shareKernelLinks(() => plain)(kernelId), identity, host: { declarations: async () => [], run: async () => null }, schedule: (_run, delay) => { retries.push(delay); return () => {} } })
  hub.retain(kernelId)
  await settle(); await settle()
  assert.equal(retries.length, 0)
  hub.close()
})

test("a surface released while its registration is on the way is unregistered once the kernel answers, while another view keeps the link", async () => {
  const { link, sent } = fakeLink()
  let answer = () => {}
  const answered = new Promise<void>(resolve => { answer = resolve })
  let baseClosed = 0
  const gated = { ...link, send: async (request: Record<string, unknown>) => { if ("RegisterUiSurface" in request) await answered; return await link.send(request as never) }, status: () => ({ state: "ready" }), onStatus: () => () => {}, close: async () => { baseClosed += 1 } } as unknown as KernelLink
  const shared = shareKernelLinks(() => gated)
  const otherView = shared(kernelId)
  const hub = createUiSurfaceHub({ openLink: id => shared(id), identity, host: { declarations: async () => [], run: async () => null } })
  const release = hub.retain(kernelId)
  await settle()
  release()
  await settle()
  assert.deepEqual(ofKind(sent, "UnregisterUiSurface"), [])
  answer()
  await settle(); await settle(); await settle()
  assert.deepEqual(ofKind(sent, "UnregisterUiSurface"), [{ surface_id: "uis-1" }])
  assert.equal(baseClosed, 0, "the other view still holds the link")
  await otherView.close()
  assert.equal(baseClosed, 1, "the hub gave its lease back")
  hub.close()
})

test("Row 1466: permanent refusal persists per (kernelId, protocol) across release/re-retain and clears when protocol upgrades", async () => {
  let protocol = 1024
  let rejectMismatch = true
  const mismatch = fakeLink(request => {
    if ("RegisterUiSurface" in request && rejectMismatch) {
      return { code: "local_transport_error", message: "relay transport failed with ui_action_mismatch: app.open (retryable=false)" }
    }
    return null
  })
  const logs: string[] = []
  const retries: number[] = []
  const hub = createUiSurfaceHub({
    openLink: () => mismatch.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { retries.push(delay); return () => {} },
    log: message => { logs.push(message) },
  })

  const release1 = hub.retain(kernelId, protocol)
  await settle(); await settle()
  assert.equal(retries.length, 0, "wrapped ui_action_mismatch must not schedule a retry")
  assert.equal(ofKind(mismatch.sent, "RegisterUiSurface").length, 1)
  assert.equal(logs.length, 1)

  // Release and re-retain at the exact same protocol (e.g. kernel reconnect or outline churn) must NOT re-register or re-log.
  release1()
  await settle()
  const release2 = hub.retain(kernelId, protocol)
  await settle(); await settle()
  assert.equal(ofKind(mismatch.sent, "RegisterUiSurface").length, 1, "same (kernelId, protocol) stays refused across release/re-retain")
  assert.equal(logs.length, 1, "no repeated ui_surface_register_failed log")
  release2()

  // Upgrading the kernel to a newer protocol clears the stale refusal and registers cleanly.
  protocol = 1042
  rejectMismatch = false
  const release3 = hub.retain(kernelId, protocol)
  await settle(); await settle()
  assert.equal(ofKind(mismatch.sent, "RegisterUiSurface").length, 2, "upgraded protocol retries registration")
  assert.equal(logs.length, 1, "upgraded registration succeeded with no extra error log")
  release3()
  hub.close()
})

test("Row 1640: transport_subscription_dropped for UI surface aborts running calls, clears surfaceId, and re-registers after backoff", async () => {
  const { link, sent, push } = fakeLink()
  const scheduled: { delay: number; run: () => void; cancelled: boolean }[] = []
  let aborted = false
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity,
    host: {
      declarations: async () => [],
      run: async (_call, signal) => new Promise((_resolve, reject) => {
        signal.addEventListener("abort", () => { aborted = true; reject(new Error("aborted")) })
      }),
    },
    retryDelaysMs: [250, 500],
    schedule: (run, delay) => {
      const entry = { delay, run, cancelled: false }
      scheduled.push(entry)
      return () => { entry.cancelled = true }
    },
  })

  const release = hub.retain(kernelId)
  try {
    await settle(); await settle()
    assert.equal(ofKind(sent, "RegisterUiSurface").length, 1)

    // Start an in-flight UI action on the registered surface.
    push({
      event: "ui_action_requested",
      surface_id: "uis-1",
      call_id: "call-1",
      action: "app.open",
      input: {},
      agent: { id: "a1", name: "Agent", colour: "slate" },
    })
    await settle()
    assert.equal(aborted, false)

    // Drop of an unrelated subscription does nothing.
    push({ event: "transport_subscription_dropped", session_id: "__kernel_resources__", message: "storage full" })
    await settle()
    assert.equal(aborted, false)
    assert.equal(scheduled.length, 0)

    // Drop of __ui_surface__ aborts running calls, ignores stale surface actions, and schedules one retry.
    push({ event: "transport_subscription_dropped", session_id: "__ui_surface__", message: "storage full" })
    push({ event: "transport_subscription_dropped", session_id: "__ui_surface__", message: "storage full" })
    await settle()
    assert.equal(aborted, true, "in-flight action on dropped surface is aborted")
    assert.equal(scheduled.length, 1, "one retry is scheduled after drop")
    assert.equal(scheduled[0]!.delay, 250)
    assert.equal(ofKind(sent, "RegisterUiSurface").length, 1, "does not re-register synchronously before backoff")

    // Firing the retry re-registers the UI surface.
    scheduled[0]!.run()
    await settle(); await settle()
    assert.equal(ofKind(sent, "RegisterUiSurface").length, 2, "re-registers UI surface after backoff")
  } finally {
    release()
    await settle()
    hub.close()
  }
})

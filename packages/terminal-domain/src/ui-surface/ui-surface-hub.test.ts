// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { uiSurfaceSentinel, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus } from "../platform/kernel-link.js"
import { shareKernelLinks } from "../platform/shared-kernel-links.js"
import { createUiSurfaceHub, UiActionFailure, type UiCall, type UiSurfaceHost } from "./ui-surface-hub.js"
import { uiSurfaceMinimumProtocolVersion } from "./ui-surface-minimum.js"

const kernelId = "kernel-a" as KernelId
const identity = { name: "Mac · Chrome", kind: "desktop" as const }

function fakeLink(refuse: (request: Record<string, unknown>) => { code: string; message?: string; retryable?: boolean } | null = () => null) {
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
  protocol = uiSurfaceMinimumProtocolVersion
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

test("row 1523 (#405): resuming the same surface across transport_resumed keeps an in-flight call running and answers once", async () => {
  const sent: Record<string, unknown>[] = []
  let subs = 0
  let listener: ((event: KernelEventRecord) => void) | null = null
  const link = {
    openUiSurface: async () => `sub-${++subs}`,
    send: async <T,>(request: Record<string, unknown>): Promise<T> => {
      sent.push(request)
      if ("RegisterUiSurface" in request) {
        const body = request.RegisterUiSurface as { readonly resume_surface_id?: string }
        return { UiSurfaceRegistered: { surface_id: body.resume_surface_id ?? "uis-1" } } as T
      }
      return {} as T
    },
    onEvent: (next: (event: KernelEventRecord) => void) => { listener = next; return () => { listener = null } },
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    close: async () => {},
  } as unknown as KernelLink

  let aborted = 0
  let runs = 0
  let finishCall!: (value: unknown) => void
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity,
    host: {
      declarations: async () => [],
      run: (_call, signal) => {
        runs += 1
        signal.addEventListener("abort", () => { aborted += 1 })
        return new Promise(resolve => { finishCall = resolve })
      },
    },
  })
  hub.retain(kernelId, 1078)
  await settle()
  listener!(requested("uis-1", "uic-1"))
  await settle()
  assert.equal(runs, 1)

  // Carrier switches while uic-1 is still running on the page:
  listener!({ event: "transport_resumed", session_id: uiSurfaceSentinel, resumed_from_event_id: null } as unknown as KernelEventRecord)
  await settle(); await settle()
  assert.equal(aborted, 0, "resumed surface must not abort the running action")
  const regs = ofKind(sent, "RegisterUiSurface")
  assert.equal(regs.length, 2)
  assert.equal(regs[1]?.subscription_request_id, "sub-2")
  assert.equal(regs[1]?.resume_surface_id, "uis-1")

  // Action completes and answers once on the new link:
  finishCall({ room: "opened" })
  await settle(); await settle()
  assert.equal(runs, 1, "action must never run twice")
  assert.deepEqual(ofKind(sent, "AnswerUiAction"), [{ call_id: "uic-1", ok: true, value: { room: "opened" } }])
  hub.close()
})

test("row 1523 (#405): resuming advances revision and flushes state changes queued during resume", async () => {
  const sent: Record<string, unknown>[] = []
  let subs = 0
  let listener: ((event: KernelEventRecord) => void) | null = null
  let releaseResume = () => {}
  const link = {
    openUiSurface: async () => `sub-${++subs}`,
    send: async <T,>(request: Record<string, unknown>): Promise<T> => {
      sent.push(request)
      if ("RegisterUiSurface" in request) {
        const body = request.RegisterUiSurface as { readonly resume_surface_id?: string }
        if (body.resume_surface_id) {
          await new Promise<void>(resolve => { releaseResume = resolve })
        }
        return { UiSurfaceRegistered: { surface_id: body.resume_surface_id ?? "uis-1" } } as T
      }
      return {} as T
    },
    onEvent: (next: (event: KernelEventRecord) => void) => { listener = next; return () => { listener = null } },
    status: () => ({ state: "ready" }),
    onStatus: () => () => {},
    close: async () => {},
  } as unknown as KernelLink

  const stateTimers: (() => void)[] = []
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: run => {
      stateTimers.push(run)
      return () => {
        const idx = stateTimers.indexOf(run)
        if (idx >= 0) stateTimers.splice(idx, 1)
      }
    },
  })
  hub.retain(kernelId, 1078)
  await settle()
  hub.setState({ view: "one" })
  stateTimers.shift()?.()
  await settle()
  assert.equal(ofKind(sent, "UpdateUiState")[0]?.revision, 1)

  // Resume begins, state changes while RegisterUiSurface(resume) is still in flight.
  listener!({ event: "transport_resumed", session_id: uiSurfaceSentinel, resumed_from_event_id: null } as unknown as KernelEventRecord)
  await settle()
  hub.setState({ view: "during-resume" })
  stateTimers.shift()?.()
  await settle()
  assert.equal(ofKind(sent, "UpdateUiState").length, 1, "UpdateUiState waits until resume completes")

  releaseResume()
  await settle(); await settle()
  const updates = ofKind(sent, "UpdateUiState")
  assert.equal(updates.length, 2, "deferred state change flushes once resume completes")
  assert.equal(updates[1]?.revision, 3, "revision advances past rev 1 and resumed rev 2")
  assert.deepEqual(updates[1]?.state, { view: "during-resume" })
  hub.close()
})

test("row 2234: list/program invalid_request refusal stays silent until the kernel program or connection changes", async () => {
  const refusalMessage = "invalid request: RegisterUiSurface.registrations[156].effect: unknown field `effect` (code=invalid_request retryable=false)"
  const refused = fakeLink(request => "RegisterUiSurface" in request ? { code: "invalid_request", retryable: false, message: refusalMessage } : null)
  const retries: number[] = []
  const logs: string[] = []
  const hub = createUiSurfaceHub({
    openLink: () => refused.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { retries.push(delay); return () => {} },
    log: message => { logs.push(message) },
  })

  const release1 = hub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(retries.length, 0, "list/schema invalid_request must not schedule a retry timer")
  assert.equal(ofKind(refused.sent, "RegisterUiSurface").length, 1)
  assert.equal(logs.length, 1)

  refused.push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  refused.push({ event: "transport_subscription_dropped", session_id: uiSurfaceSentinel })
  await settle(); await settle()
  assert.equal(retries.length, 0, "transport events on the same refused surface must not retry")
  assert.equal(ofKind(refused.sent, "RegisterUiSurface").length, 1)

  release1()
  await settle()
  const release2 = hub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(refused.sent, "RegisterUiSurface").length, 1, "same (kernelId, protocol) on unchanged link stays refused across release/re-retain")
  assert.equal(logs.length, 1)
  release2()
  hub.close()

  // Also covers a plain Error carrying code=invalid_request retryable=false only in its message text.
  const textOnlySent: Record<string, unknown>[] = []
  const textOnlyRetries: number[] = []
  const textOnlyLink = {
    kernelId,
    async openUiSurface() { return "sub-text" },
    async send(request: Record<string, unknown>) {
      textOnlySent.push(request)
      if ("RegisterUiSurface" in request) throw new Error(refusalMessage)
      return {}
    },
    onEvent() { return () => {} },
    async close() {},
  } as unknown as KernelLink
  const textHub = createUiSurfaceHub({
    openLink: () => textOnlyLink,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { textOnlyRetries.push(delay); return () => {} },
  })
  textHub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(textOnlyRetries.length, 0, "message-only list invalid_request refusal must not schedule a retry")
  assert.equal(ofKind(textOnlySent, "RegisterUiSurface").length, 1)
  textHub.close()
})

test("row 2234: recoverable retryable=false refusals (device_locked, authorization_denied, stale key) retry slowly without the list and immediately on unlock or access/link change", async () => {
  // 1) device_locked on openUiSurface: never loads declarations or sends RegisterUiSurface while locked; retries slowly (60s) and immediately on unlock.
  let locked = true
  let declarationsCalls = 0
  const lockSent: Record<string, unknown>[] = []
  const lockEvents = new Set<(event: KernelEventRecord) => void>()
  const lockLink = {
    kernelId,
    async openUiSurface() {
      if (locked) throw Object.assign(new Error("This device is locked. (code=device_locked retryable=false)"), { code: "device_locked", retryable: false })
      return "sub-unlocked"
    },
    async send<T>(request: Record<string, unknown>): Promise<T> {
      lockSent.push(request)
      if ("RegisterUiSurface" in request) return { UiSurfaceRegistered: { surface_id: "uis-1" } } as T
      return {} as T
    },
    onEvent(handler: (event: KernelEventRecord) => void) { lockEvents.add(handler); return () => { lockEvents.delete(handler) } },
    async close() {},
  } as unknown as KernelLink
  const lockScheduled: { delay: number; run: () => void; cancelled: boolean }[] = []
  const lockHub = createUiSurfaceHub({
    openLink: () => lockLink,
    identity,
    host: { declarations: async () => { declarationsCalls += 1; return [{ name: "app.open" }] }, run: async () => null },
    schedule: (run, delay) => {
      const entry = { delay, run, cancelled: false }
      lockScheduled.push(entry)
      return () => { entry.cancelled = true }
    },
  })
  lockHub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(declarationsCalls, 0, "device_locked on openUiSurface must not load or send the action list")
  assert.equal(ofKind(lockSent, "RegisterUiSurface").length, 0)
  assert.deepEqual(lockScheduled.map(e => e.delay), [60_000], "device_locked backs off to once a minute")

  locked = false
  for (const h of [...lockEvents]) h({ event: "transport_resumed", session_id: "__kernel_resources__", source: "device_unlocked" } as unknown as KernelEventRecord)
  await settle(); await settle()
  assert.equal(lockScheduled[0]!.cancelled, true, "unlock cancels the 60s timer")
  assert.equal(declarationsCalls, 1)
  assert.equal(ofKind(lockSent, "RegisterUiSurface").length, 1, "unlock registers immediately")
  lockHub.close()

  // 2) authorization_denied (retryable=false): retries slowly (60s) and immediately when link/access transitions back to ready.
  let denied = true
  let authStatus: import("../platform/kernel-link.js").KernelLinkStatus = { state: "ready", protocol: 1080 }
  const authStatusListeners = new Set<(s: import("../platform/kernel-link.js").KernelLinkStatus) => void>()
  const authSent: Record<string, unknown>[] = []
  const authLink = {
    kernelId,
    status: () => authStatus,
    onStatus(listener: (s: import("../platform/kernel-link.js").KernelLinkStatus) => void) {
      authStatusListeners.add(listener)
      return () => { authStatusListeners.delete(listener) }
    },
    async openUiSurface() {
      if (denied) throw Object.assign(new Error("terminal key is unpaired or revoked (code=authorization_denied retryable=false)"), { code: "authorization_denied", retryable: false })
      return "sub-granted"
    },
    async send<T>(request: Record<string, unknown>): Promise<T> {
      authSent.push(request)
      if ("RegisterUiSurface" in request) return { UiSurfaceRegistered: { surface_id: "uis-2" } } as T
      return {} as T
    },
    onEvent() { return () => {} },
    async close() {},
  } as unknown as KernelLink
  const authScheduled: { delay: number; run: () => void; cancelled: boolean }[] = []
  const authHub = createUiSurfaceHub({
    openLink: () => authLink,
    identity,
    host: { declarations: async () => [{ name: "app.open" }], run: async () => null },
    schedule: (run, delay) => {
      const entry = { delay, run, cancelled: false }
      authScheduled.push(entry)
      return () => { entry.cancelled = true }
    },
  })
  authHub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.deepEqual(authScheduled.map(e => e.delay), [60_000], "authorization_denied retries slowly at 60s")
  assert.equal(ofKind(authSent, "RegisterUiSurface").length, 0)

  denied = false
  authStatus = { state: "access-expired", issuer: "kernel" }
  for (const l of [...authStatusListeners]) l(authStatus)
  authStatus = { state: "ready", protocol: 1080 }
  for (const l of [...authStatusListeners]) l(authStatus)
  await settle(); await settle()
  assert.equal(authScheduled[0]!.cancelled, true, "restored access cancels slow timer")
  assert.equal(ofKind(authSent, "RegisterUiSurface").length, 1, "restored access registers immediately")
  authHub.close()

  // 3) invalid_request for decryption/stale key ("invalid relay request payload") is recoverable, NOT permanently silenced.
  const stale = fakeLink(request => "RegisterUiSurface" in request
    ? { code: "invalid_request", retryable: false, message: "invalid relay request payload: decryption failed (code=invalid_request retryable=false)" }
    : null)
  const staleRetries: number[] = []
  const staleHub = createUiSurfaceHub({
    openLink: () => stale.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { staleRetries.push(delay); return () => {} },
  })
  staleHub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.deepEqual(staleRetries, [60_000], "stale-key invalid relay request payload retries slowly instead of going permanently silent")
  staleHub.close()
})

test("row 2234: a retryable refusal (retryable=true, e.g. transport_error while pairing) keeps retrying with normal backoff", async () => {
  let failCount = 2
  const pairing = fakeLink(request => {
    if ("RegisterUiSurface" in request && failCount > 0) {
      failCount -= 1
      return { code: "transport_error", retryable: true, message: "transport error while pairing (code=transport_error retryable=true)" }
    }
    return null
  })
  const scheduled: { delay: number; run: () => void }[] = []
  const hub = createUiSurfaceHub({
    openLink: () => pairing.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (run, delay) => { scheduled.push({ delay, run }); return () => {} },
  })

  hub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(pairing.sent, "RegisterUiSurface").length, 1)
  assert.deepEqual(scheduled.map(entry => entry.delay), [2_000])

  scheduled[0]!.run()
  await settle(); await settle()
  assert.equal(ofKind(pairing.sent, "RegisterUiSurface").length, 2)
  assert.deepEqual(scheduled.map(entry => entry.delay), [2_000, 4_000])

  scheduled[1]!.run()
  await settle(); await settle()
  assert.equal(ofKind(pairing.sent, "RegisterUiSurface").length, 3)
  assert.equal(scheduled.length, 2, "succeeds on third attempt with no further retries")
  hub.close()
})

test("row 2234: a replaced kernel program with the SAME protocol number (new process identity or new connection) is asked again", async () => {
  // 1) Same protocol (1080), kernel restarted behind a relay that stayed up: RelayStatus runtime_process_identity changes.
  let pid = 100
  let rejectInvalid = true
  const sent: Record<string, unknown>[] = []
  const handlers = new Set<(event: KernelEventRecord) => void>()
  const statusListeners = new Set<(s: import("../platform/kernel-link.js").KernelLinkStatus) => void>()
  let linkStatus: import("../platform/kernel-link.js").KernelLinkStatus = { state: "ready", protocol: 1080 }
  let subs = 0
  const link = {
    kernelId,
    status: () => linkStatus,
    onStatus(listener: (s: import("../platform/kernel-link.js").KernelLinkStatus) => void) {
      statusListeners.add(listener)
      return () => { statusListeners.delete(listener) }
    },
    async openUiSurface() { return `sub-${++subs}` },
    async send<T>(request: Record<string, unknown>): Promise<T> {
      sent.push(request)
      if ("RelayStatus" in request) {
        return { RelayStatus: { status: { local_daemon_protocol_version: 1080, runtime_process_identity: { pid, linux_boot_id: "boot-1", start_time_ticks: String(pid * 10) } } } } as T
      }
      if ("RegisterUiSurface" in request) {
        if (rejectInvalid) {
          throw Object.assign(new Error("invalid request: RegisterUiSurface.registrations[0].effect: unknown field `effect` (code=invalid_request retryable=false)"), { code: "invalid_request", retryable: false })
        }
        return { UiSurfaceRegistered: { surface_id: "uis-new" } } as T
      }
      return {} as T
    },
    onEvent(handler: (event: KernelEventRecord) => void) { handlers.add(handler); return () => { handlers.delete(handler) } },
    async close() {},
  } as unknown as KernelLink
  const push = (event: Record<string, unknown>) => { for (const h of [...handlers]) h(event as unknown as KernelEventRecord) }
  const retries: number[] = []
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: (_run, delay) => { retries.push(delay); return () => {} },
  })

  const release1 = hub.retain(kernelId, 1080)
  await settle(); await settle(); await settle()
  assert.equal(retries.length, 0)
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 1)

  // Relay blip on the SAME kernel process (pid still 100): must NOT re-send RegisterUiSurface.
  push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  await settle(); await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 1, "same process identity stays silent on transport_resumed")

  // Kernel program replaced with SAME protocol 1080 (new pid 200): must clear refusal and register cleanly.
  pid = 200
  rejectInvalid = false
  push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  await settle(); await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 2, "replaced kernel process with same protocol registers again")
  release1()
  hub.close()

  // 2) Same protocol (1080), kernel replaced across a link disconnect + release + re-retain (non-Linux / no process identity).
  let rejectConn = true
  let connStatus: import("../platform/kernel-link.js").KernelLinkStatus = { state: "ready", protocol: 1080 }
  const connListeners = new Set<(s: import("../platform/kernel-link.js").KernelLinkStatus) => void>()
  const connSent: Record<string, unknown>[] = []
  const connLink = {
    kernelId,
    status: () => connStatus,
    onStatus(listener: (s: import("../platform/kernel-link.js").KernelLinkStatus) => void) {
      connListeners.add(listener)
      return () => { connListeners.delete(listener) }
    },
    async openUiSurface() { return "sub-conn" },
    async send<T>(request: Record<string, unknown>): Promise<T> {
      connSent.push(request)
      if ("RegisterUiSurface" in request) {
        if (rejectConn) {
          throw Object.assign(new Error("invalid request: RegisterUiSurface.registrations[0].effect: unknown field `effect` (code=invalid_request retryable=false)"), { code: "invalid_request", retryable: false })
        }
        return { UiSurfaceRegistered: { surface_id: "uis-reconnected" } } as T
      }
      return {} as T
    },
    onEvent() { return () => {} },
    async close() {},
  } as unknown as KernelLink
  const hub2 = createUiSurfaceHub({
    openLink: () => connLink,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: () => () => {},
  })

  const relA = hub2.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(connSent, "RegisterUiSurface").length, 1)

  // Kernel goes away (reconnecting) -> ui-surface releases -> replaced kernel reconnects with SAME protocol 1080.
  connStatus = { state: "reconnecting", reason: "restarting" }
  for (const l of [...connListeners]) l(connStatus)
  relA()
  await settle()

  rejectConn = false
  connStatus = { state: "ready", protocol: 1080 }
  const relB = hub2.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(connSent, "RegisterUiSurface").length, 2, "new connection at the same protocol clears refusal and registers again")
  relB()
  hub2.close()
})

test("row 2234: a kernel replaced by one with the same protocol number while the page had let go of it is asked again without a reload", async () => {
  let pid = 100, refuse = true
  const { link, sent, push } = fakeLink(request => refuse && "RegisterUiSurface" in request ? { code: "invalid_request", retryable: false } : null)
  const answer = link.send.bind(link)
  Object.assign(link, {
    async close() {},
    async send(request: Record<string, unknown>) {
      const reply = await answer(request)
      return "RelayStatus" in request ? { RelayStatus: { status: { runtime_process_identity: { pid, linux_boot_id: "boot-1", start_time_ticks: "1" } } } } : reply
    },
  })
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: async () => null }, schedule: () => () => {} })
  // The page names only the protocol, never the program (data/ui-surface.ts).
  const first = hub.retain(kernelId, 1080)
  await settle(); await settle()
  first()
  const second = hub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 1, "the program that refused is not asked twice")

  // Replaced while the page holds it for the second time: the resumed link is noticed.
  pid = 200
  push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 2)
  second()

  // Replaced while the page holds it not at all.
  pid = 300; refuse = false
  hub.retain(kernelId, 1080)
  await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 3)
  hub.close()
})

test("row 2335: ui_surface transport_resumed tagged device_unlocked still re-registers an existing surface after unlock", async () => {
  const { link, sent, push } = fakeLink()
  const hub = createUiSurfaceHub({ openLink: () => link, identity, host: { declarations: async () => [], run: async () => null }, schedule: () => () => {} })
  const stop = hub.retain(kernelId, 1100)
  await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 1)

  // On unlock, ui_surface resumes with source: "device_unlocked" while surfaceId is already set and slowRetry is false.
  push({ event: "transport_resumed", session_id: uiSurfaceSentinel, resumed_from_event_id: null, source: "device_unlocked" } as never)
  await settle(); await settle()
  assert.equal(ofKind(sent, "RegisterUiSurface").length, 2, "ui_surface resume with source=device_unlocked must re-register the surface")
  stop()
  hub.close()
})

test("row 2572: ui_action_mismatch notifies onMismatch once without retrying and clears only after registration succeeds (never on reconnect)", async () => {
  let rejectMismatch = true
  let linkStatus: import("../platform/kernel-link.js").KernelLinkStatus = { state: "ready", protocol: uiSurfaceMinimumProtocolVersion }
  const statusListeners = new Set<(status: import("../platform/kernel-link.js").KernelLinkStatus) => void>()
  const mismatch = fakeLink(request => (
    "RegisterUiSurface" in request && rejectMismatch
      ? { code: "local_transport_error", message: "relay transport failed with ui_action_mismatch: app.open; reload the page (retryable=false)" }
      : null
  ))
  Object.assign(mismatch.link, {
    status: () => linkStatus,
    onStatus(listener: (status: import("../platform/kernel-link.js").KernelLinkStatus) => void) {
      statusListeners.add(listener)
      return () => { statusListeners.delete(listener) }
    },
    close: async () => {},
  })
  const seen: { kernelId: KernelId; protocol: number | null; code: string; message: string }[] = []
  const cleared: KernelId[] = []
  const hub = createUiSurfaceHub({
    openLink: () => mismatch.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: () => () => {},
    onMismatch: info => { seen.push(info) },
    onMismatchCleared: id => { cleared.push(id) },
  })

  const release1 = hub.retain(kernelId, uiSurfaceMinimumProtocolVersion)
  await settle(); await settle()
  assert.equal(seen.length, 1)
  assert.equal(seen[0]!.kernelId, kernelId)
  assert.equal(seen[0]!.protocol, uiSurfaceMinimumProtocolVersion)
  assert.equal(seen[0]!.code, "ui_action_mismatch")
  assert.match(seen[0]!.message, /app\.open/)

  // Outline churn / transport_resumed on the same program must not spam onMismatch.
  mismatch.push({ event: "transport_resumed", session_id: uiSurfaceSentinel })
  await settle(); await settle()
  release1()
  const release2 = hub.retain(kernelId, uiSurfaceMinimumProtocolVersion)
  await settle(); await settle()
  assert.equal(seen.length, 1, "onMismatch fires once per refused program")

  // Link drop/reconnect while mismatch persists retries registration but must NOT fire onMismatchCleared
  // (clearing the durable reload guard before registration succeeds would cause reconnect reload loops).
  linkStatus = { state: "reconnecting", reason: "relay drop" }
  for (const listener of [...statusListeners]) listener(linkStatus)
  linkStatus = { state: "ready", protocol: uiSurfaceMinimumProtocolVersion }
  for (const listener of [...statusListeners]) listener(linkStatus)
  await settle(); await settle()
  mismatch.push({ event: "transport_reconnect_completed" })
  await settle(); await settle()
  assert.equal(cleared.length, 0, "disconnect/reconnect while mismatch persists must never report recovery")
  release2()

  // Protocol upgrade + successful registration finally reports onMismatchCleared.
  rejectMismatch = false
  const release3 = hub.retain(kernelId, uiSurfaceMinimumProtocolVersion + 1)
  await settle(); await settle()
  assert.deepEqual(cleared, [kernelId], "successful registration notifies onMismatchCleared")
  release3()
  hub.close()

  // Non-version permanent refusal (ui_surface_unsupported) must not trigger a page reload mismatch notice.
  const unsupported = fakeLink(request => "RegisterUiSurface" in request ? { code: "ui_surface_unsupported" } : null)
  const unsupportedSeen: unknown[] = []
  const unsupportedHub = createUiSurfaceHub({
    openLink: () => unsupported.link,
    identity,
    host: { declarations: async () => [], run: async () => null },
    schedule: () => () => {},
    onMismatch: info => { unsupportedSeen.push(info) },
  })
  unsupportedHub.retain(kernelId, uiSurfaceMinimumProtocolVersion)
  await settle(); await settle()
  assert.equal(unsupportedSeen.length, 0)
  unsupportedHub.close()
})

test("row 2924: ui-surface-hub passes protocol to host.declarations and re-registers when protocol resolves from null", async () => {
  const seenProtocols: Array<number | null | undefined> = []
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  const linkStatus: KernelLinkStatus = { state: "ready", protocol: null }
  const fake = fakeLink()
  const link: KernelLink = {
    ...fake.link,
    status: () => linkStatus,
    onStatus(listener) {
      statusListeners.add(listener)
      return () => { statusListeners.delete(listener) }
    },
  }
  const hub = createUiSurfaceHub({
    openLink: () => link,
    identity,
    host: {
      declarations: async protocol => {
        seenProtocols.push(protocol)
        return typeof protocol === "number" && protocol >= 1130
          ? [{ name: "dock.hide" }, { name: "prompt.hide" }]
          : [{ name: "dock.hide" }]
      },
      run: async () => null,
    },
    schedule: () => () => {},
  })

  const release = hub.retain(kernelId)
  await settle(); await settle()
  assert.deepEqual(seenProtocols, [null])
  const firstCalls = ofKind(fake.sent, "RegisterUiSurface")
  assert.equal(firstCalls.length, 1)
  assert.equal(firstCalls[0]!.resume_surface_id, undefined)
  assert.deepEqual(firstCalls[0]!.registrations, [{ name: "dock.hide" }])

  for (const listener of [...statusListeners]) listener({ state: "ready", protocol: 1130 })
  await settle(); await settle()
  assert.deepEqual(seenProtocols, [null, 1130])
  const allCalls = ofKind(fake.sent, "RegisterUiSurface")
  assert.equal(allCalls.length, 2)
  assert.equal(allCalls[1]!.resume_surface_id, "uis-1")
  assert.deepEqual(allCalls[1]!.registrations, [{ name: "dock.hide" }, { name: "prompt.hide" }])

  release()
  hub.close()
})

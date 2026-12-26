// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1436: an open App view whose kernel lease lapsed during a connection outage is checked again the moment the
// transport carries requests, without waiting for the next lease beat and without a chariox.lease call the kernel refuses.
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { base64, unbase64 } from "@chariox/app-view-host/bundle.mjs"
import { KernelRefusal, type KernelId, type KernelLinkStatus } from "@chariox/terminal-domain"
import { openNativeAppView } from "./native-app-view.js"

const LEASE_MS = 60_000
const packModule = "@chariox/app-view-host/pack.mjs"

type Request = Record<string, Record<string, unknown> | undefined>

async function fakeKernel() {
  const { packView } = await import(packModule) as { packView: (...args: unknown[]) => Promise<{ bundle: { files: { body_base64: string }[]; manifest: string; inventory: string; signature: unknown }; trust: unknown }> }
  const key = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"])
  const packed = await packView({ schema: "chariox.app.v2", appContractVersion: 3, publisher: { id: "com.example", keyId: "test" }, ui: { entry: "ui/index.html" } },
    { schema: "chariox.app-view-source.v1", rootId: "root", script: "", style: "" }, key)
  const bytes = unbase64(packed.bundle.files[0]!.body_base64)
  const delivery = { view_id: "client-app-" + "a".repeat(32), installation_id: "installed", generation: "1", package_digest: "sha256:" + "1".repeat(64),
    trust: packed.trust, tier: { kind: "untrusted" }, bundle: { manifest: packed.bundle.manifest, inventory: packed.bundle.inventory, signature: packed.bundle.signature } }
  const views = new Set<string>()
  const statusListeners = new Set<(status: KernelLinkStatus) => void>()
  const eventListeners = new Set<(record: never) => void>()
  const kernel = {
    views,
    transportUp: true,
    current: { state: "ready", protocol: 1041 } as KernelLinkStatus,
    /** What reached the kernel, in order: `list`, `lease` (granted) or `lease-refused`. */
    calls: [] as string[],
    setStatus(status: KernelLinkStatus) { kernel.current = status; for (const listener of statusListeners) listener(status) },
    emit(record: Record<string, unknown>) { for (const listener of eventListeners) listener(record as never) },
    link: {
      async send<T>(request: Request): Promise<T> {
        if (!kernel.transportUp) throw new Error("kernel websocket error")
        const reply = (value: unknown) => value as T
        if (request.OpenUserAppView) {
          views.add("user-app-" + "b".repeat(32))
          return reply({ UserAppViewOpened: { view: { view_id: "user-app-" + "b".repeat(32), installation_id: "installed", generation: "1" } } })
        }
        const delivered = request.ClientAppView
        if (delivered?.Open) return reply({ ClientAppView: { Opened: delivery } })
        if (delivered?.Check) return reply({ ClientAppView: { Valid: { view_id: delivery.view_id, generation: delivery.generation } } })
        if (delivered?.Close) return reply({ ClientAppView: { Closed: { view_id: delivery.view_id } } })
        if (delivered?.Read) {
          const { offset, max_bytes } = delivered.Read as { offset: number; max_bytes: number }
          const end = Math.min(offset + max_bytes, bytes.length)
          return reply({ ClientAppView: { Chunk: { view_id: delivery.view_id, offset, body_base64: base64(bytes.slice(offset, end)), eof: end === bytes.length } } })
        }
        if (request.ListUserAppViews) {
          kernel.calls.push("list")
          return reply({ UserAppViewsListed: { views: [...views].map(view_id => ({ view_id })) } })
        }
        const call = request.CallUserAppView as { view_id: string; method: string } | undefined
        if (call?.method === "chariox.lease") {
          if (!views.has(call.view_id)) { kernel.calls.push("lease-refused"); throw new KernelRefusal("user_domain_not_granted") }
          kernel.calls.push("lease")
          return reply({ UserAppViewCallResult: { result: { lease_ms: LEASE_MS } } })
        }
        if (request.CloseUserAppView) { views.delete(String(request.CloseUserAppView.view_id)); return reply({ UserAppViewClosed: {} }) }
        throw new Error("unexpected request " + Object.keys(request)[0])
      },
      status: () => kernel.current,
      onStatus(listener: (status: KernelLinkStatus) => void) { statusListeners.add(listener); return () => { statusListeners.delete(listener) } },
      onEvent(listener: (record: never) => void) { eventListeners.add(listener); return () => { eventListeners.delete(listener) } },
    },
  }
  return kernel
}

const settle = async () => { for (let i = 0; i < 10; i++) await new Promise<void>(resolve => setImmediate(resolve)) }

/** Opens the view on a ready link, then drops the transport for `outageMs` (the link reports reconnecting), reaping the view at 58 s. */
async function openThroughOutage(t: TestContext, outageMs: number) {
  t.mock.timers.enable({ apis: ["setInterval", "Date"], now: 1_000_000 })
  const kernel = await fakeKernel()
  const view = await openNativeAppView(kernel.link, "k1" as KernelId, "installed")
  t.after(() => view.close().catch(() => undefined))
  let endedAt: number | null = null
  void view.ended.then(() => { endedAt = Date.now() })
  kernel.transportUp = false
  kernel.setStatus({ state: "reconnecting", reason: "The connection to the relay was lost." })
  for (let s = 1; s * 1000 <= outageMs; s++) {
    t.mock.timers.tick(1000)
    if (s === 58) kernel.views.clear()
    await settle()
  }
  assert.equal(endedAt, null, "nothing reached the kernel during the outage")
  kernel.calls.length = 0
  // The transport reconnects; the link's own reconnect backoff still reports "reconnecting".
  kernel.transportUp = true
  return { kernel, view, endedAt: () => endedAt, upAt: Date.now() }
}

test("row 1436: a view reaped during a 75 s outage ends the moment the transport resumes, through ListUserAppViews, with no refused lease", async t => {
  const { kernel, endedAt, upAt } = await openThroughOutage(t, 75_000)
  kernel.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null })
  await settle()
  assert.equal(endedAt(), upAt, "the view ends on reconnect, before any further lease beat")
  assert.deepEqual(kernel.calls, ["list"], "only ListUserAppViews reached the kernel; no chariox.lease was refused")
})

test("row 1436: without a resume signal the next beat still checks the view while the link reports reconnecting, with no refused lease", async t => {
  const { kernel, endedAt } = await openThroughOutage(t, 75_000)
  for (let s = 1; s <= 15 && endedAt() === null; s++) { t.mock.timers.tick(1000); await settle() }
  assert.notEqual(endedAt(), null, "the next beat ends the reaped view although the link still says reconnecting")
  assert.deepEqual(kernel.calls, ["list"])
})

test("row 1436: a view the kernel still holds after a short outage is leased again the moment the transport resumes", async t => {
  const { kernel, endedAt } = await openThroughOutage(t, 20_000)
  kernel.emit({ event: "transport_resumed", session_id: "__kernel_resources__", resumed_from_event_id: null })
  await settle()
  assert.equal(endedAt(), null)
  assert.deepEqual(kernel.calls, ["list", "lease"], "checked, then leased again at once")
})

test("Row 1600: openNativeAppView pipelines OpenUserAppView with bundle delivery and does not block return on delivery Close", async t => {
  const kernel = await fakeKernel()
  const baseSend = kernel.link.send.bind(kernel.link)
  let releaseOpenView: () => void = () => {}
  let sawClientDeliveryOpenWhileOpenPending = false
  let releaseDeliveryClose: () => void = () => {}
  let openPending = false

  kernel.link.send = async <T,>(request: Request): Promise<T> => {
    if (request.OpenUserAppView) {
      openPending = true
      await new Promise<void>(resolve => { releaseOpenView = resolve })
      openPending = false
    }
    if (request.ClientAppView?.Open) {
      if (openPending) sawClientDeliveryOpenWhileOpenPending = true
    }
    if (request.ClientAppView?.Close) {
      await new Promise<void>(resolve => { releaseDeliveryClose = resolve })
    }
    return baseSend<T>(request)
  }

  const opening = openNativeAppView(kernel.link, "k-pipe" as KernelId, "installed")
  await settle()
  assert.equal(sawClientDeliveryOpenWhileOpenPending, true, "ClientAppView.Open must start in parallel while OpenUserAppView is still in flight")
  releaseOpenView()
  const view = await opening
  t.after(() => { releaseDeliveryClose(); return view.close().catch(() => undefined) })
  assert.ok(view.viewId.startsWith("user-app-"), "openNativeAppView must resolve without waiting for ClientAppView.Close")
  releaseDeliveryClose()
})

test("Row 1600: openNativeAppView closes the opened kernel view when tier admission refuses", async () => {
  const kernel = await fakeKernel()
  await assert.rejects(
    openNativeAppView(kernel.link, "k-refuse" as KernelId, "installed", () => { throw new Error("tier refused") }),
    /tier refused/,
  )
  assert.equal(kernel.views.size, 0, "opened kernel view must be closed when delivery/admission fails")
})

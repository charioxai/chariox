// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2978 (#1924): an App that cannot start shows one short plain sentence from the kernel's
// structured failure code (never internal codes) and only buttons that lead somewhere real.
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { KernelRefusal, type KernelId, type KernelLink, type KernelRequest, type Navigator } from "@chariox/terminal-domain"

import { CALL, RESULT } from "@chariox/app-view-host/call-bridge.mjs"
import { base64, unbase64 } from "@chariox/app-view-host/bundle.mjs"
import { AppViewWindow } from "./app-view-window.js"
import { readAppStartFailure } from "./app-start-failure.js"

const settle = (ms = 50) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

const INTERNAL_CODE_PATTERN = /\b(?:app_lifecycle|app_worker|app_wasm|app_aot|app_install|app_update)_[a-z0-9_]+\b|\(code=/i

function startFailure(code: string, message: string, retryable = true): KernelRefusal {
  return Object.assign(new KernelRefusal(`${message} (code=${code} retryable=${retryable})`), { code, retryable })
}

async function mountWindow(
  t: TestContext,
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
  props: {
    readonly title?: string
    readonly appId?: string
    readonly hasMachineUpdate?: boolean
    readonly onOpenMachineUpdate?: (kernelId: KernelId) => void
    readonly onOpenAppSettings?: (kernelId: KernelId) => void
  } = {},
) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLButtonElement: globalThis.HTMLButtonElement,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLButtonElement: dom.window.HTMLButtonElement,
  })
  const container = dom.window.document.createElement("div")
  dom.window.document.body.appendChild(container)
  const link = {
    send: <T,>(request: KernelRequest) => send(request as Record<string, unknown>) as Promise<T>,
    status: () => ({ state: "ready", protocol: 1103 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    close: async () => {},
  } as unknown as KernelLink
  const navigator = {
    kernels: {
      get: () => ({ byId: { k1: { id: "k1", name: "round-m1", machineName: "round-m1", link: { state: "ready", protocol: 1103 } } } }),
      subscribe: () => () => {},
    },
    openViewLink: () => link,
    requestKernel: (_kernelId: KernelId, request: KernelRequest) => send(request as Record<string, unknown>),
  } as unknown as Navigator

  const root = createRoot(container)
  t.after(async () => {
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  await act(async () => {
    root.render(
      <AppViewWindow
        navigator={navigator}
        kernelId={"k1" as KernelId}
        installationId="inst-camera"
        appId={props.appId ?? "com.chariox.camera"}
        title={props.title ?? "Camera"}
        hasMachineUpdate={props.hasMachineUpdate}
        onOpenMachineUpdate={props.onOpenMachineUpdate}
        onOpenAppSettings={props.onOpenAppSettings}
        focused
      />,
    )
  })
  return { container }
}

test("row 2978: APP_START_RETRY shows one short sentence and only Open again (never guesses Update Chariox)", async t => {
  let openAttempts = 0
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) {
        openAttempts += 1
        throw startFailure("APP_START_RETRY", "The App did not finish starting.")
      }
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      return {}
    },
    {
      hasMachineUpdate: true,
      onOpenMachineUpdate: () => {},
    },
  )
  await settle(60)

  const failed = container.querySelector("[data-app-view-failed]")
  assert.ok(failed, "renders failure placeholder")
  const text = failed.textContent ?? ""
  assert.doesNotMatch(text, INTERNAL_CODE_PATTERN, "must never show an internal failure code or transport suffix")
  assert.ok(text.includes("The App did not finish starting."), "shows the kernel's short plain sentence")
  const buttons = Array.from(failed.querySelectorAll("button"))
  assert.deepEqual(buttons.map(button => button.textContent?.trim()), ["Open again"])

  const before = openAttempts
  await act(async () => { buttons[0]!.click() })
  await settle(60)
  assert.ok(openAttempts > before, "clicking Open again retries starting the App")
})

test("row 2978: APP_START_UPDATE_MACHINE offers Update Chariox and Open again when a machine update exists", async t => {
  const updatedMachines: KernelId[] = []
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) {
        throw startFailure("APP_START_UPDATE_MACHINE", "Chariox on this machine needs an update to run this App.", false)
      }
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      return {}
    },
    {
      title: "Music",
      appId: "com.chariox.music",
      hasMachineUpdate: true,
      onOpenMachineUpdate: kernelId => { updatedMachines.push(kernelId) },
    },
  )
  await settle(60)

  const failedWithUpdate = container.querySelector("[data-app-view-failed]")
  assert.ok(failedWithUpdate, "renders failure placeholder when update exists")
  assert.doesNotMatch(failedWithUpdate.textContent ?? "", INTERNAL_CODE_PATTERN)
  assert.deepEqual(
    Array.from(failedWithUpdate.querySelectorAll("button")).map(button => button.textContent?.trim()),
    ["Update Chariox", "Open again"],
  )
  await act(async () => {
    failedWithUpdate.querySelector<HTMLButtonElement>('button[data-action="update-app-machine"]')?.click()
  })
  assert.deepEqual(updatedMachines, ["k1"], "clicking Update Chariox opens Software Update for this kernel")
})

test("row 2978: APP_START_UPDATE_MACHINE hides Update Chariox when no machine update exists", async t => {
  const updatedMachines: KernelId[] = []
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) {
        throw startFailure("APP_START_UPDATE_MACHINE", "Chariox on this machine needs an update to run this App.", false)
      }
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      return {}
    },
    {
      title: "Music",
      appId: "com.chariox.music",
      hasMachineUpdate: false,
      onOpenMachineUpdate: kernelId => { updatedMachines.push(kernelId) },
    },
  )
  await settle(60)

  const failedWithoutUpdate = container.querySelector("[data-app-view-failed]")
  assert.ok(failedWithoutUpdate, "renders failure placeholder when no update exists")
  assert.deepEqual(
    Array.from(failedWithoutUpdate.querySelectorAll("button")).map(button => button.textContent?.trim()),
    ["Open again"],
    "must not offer a dead Update Chariox button when no Chariox update exists for this machine",
  )
})

test("row 2978: APP_START_STOPPED offers Start App button that starts the worker and reopens", async t => {
  let openAttempts = 0
  const controlRequests: Record<string, unknown>[] = []
  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      openAttempts += 1
      throw startFailure("APP_START_STOPPED", "The App is stopped.", false)
    }
    if ("ControlAppWorker" in request) {
      controlRequests.push(request.ControlAppWorker as Record<string, unknown>)
      return { AppWorkerControlled: { installation_id: "inst-camera", phase: "running" } }
    }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    return {}
  })
  await settle(60)

  const failed = container.querySelector("[data-app-view-failed]")
  assert.ok(failed, "renders failure placeholder")
  assert.ok((failed.textContent ?? "").includes("The App is stopped."))
  const startButton = failed.querySelector<HTMLButtonElement>('button[data-action="start-app-worker"]')
  assert.ok(startButton, "offers Start App button right in the window")
  assert.equal(startButton.textContent?.trim(), "Start App")

  const before = openAttempts
  await act(async () => { startButton.click() })
  await settle(60)
  assert.deepEqual(controlRequests, [{ installation_id: "inst-camera", action: "start" }], "Start App sends ControlAppWorker start")
  assert.ok(openAttempts > before, "reopens the App after starting its worker")
})

test("row 2978: APP_START_OPEN_SETTINGS offers Open Settings button wired to Apps settings on that machine", async t => {
  const openedSettings: KernelId[] = []
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) {
        throw startFailure("APP_START_OPEN_SETTINGS", "This App's publisher is not trusted on this machine.", false)
      }
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      return {}
    },
    {
      onOpenAppSettings: kernelId => { openedSettings.push(kernelId) },
    },
  )
  await settle(60)

  const failed = container.querySelector("[data-app-view-failed]")
  assert.ok(failed, "renders failure placeholder")
  assert.ok((failed.textContent ?? "").includes("This App's publisher is not trusted on this machine."))
  const settingsButton = failed.querySelector<HTMLButtonElement>('button[data-action="open-app-settings"]')
  assert.ok(settingsButton, "offers Open Settings button")
  assert.equal(settingsButton.textContent?.trim(), "Open Settings")
  await act(async () => { settingsButton.click() })
  assert.deepEqual(openedSettings, ["k1"], "clicking Open Settings opens Apps settings on this machine")
})

test("row 2978: readAppStartFailure maps only the kernel's five codes and leaves ordinary App errors alone", () => {
  assert.deepEqual(
    readAppStartFailure(startFailure("APP_START_RETRY", "The App did not finish starting.")),
    { message: "The App did not finish starting.", action: "retry" },
  )
  assert.deepEqual(
    readAppStartFailure(Object.assign(new Error("The App is stopped."), { code: "APP_START_STOPPED" })),
    { message: "The App is stopped.", action: "start" },
  )
  assert.deepEqual(
    readAppStartFailure(Object.assign(new Error("Chariox on this machine needs an update to run this App."), { code: "APP_START_UPDATE_MACHINE" })),
    { message: "Chariox on this machine needs an update to run this App.", action: "update-machine" },
  )
  assert.deepEqual(
    readAppStartFailure(Object.assign(new Error("This App needs an update to run on this version of Chariox."), { code: "APP_UPDATE_REQUIRED" })),
    { message: "This App needs an update to run on this version of Chariox.", action: "update-app" },
  )
  assert.deepEqual(
    readAppStartFailure(Object.assign(new Error("This App's publisher is not trusted on this machine."), { code: "APP_START_OPEN_SETTINGS" })),
    { message: "This App's publisher is not trusted on this machine.", action: "open-settings" },
  )
  assert.equal(readAppStartFailure(Object.assign(new Error("Song not found"), { code: "NOT_FOUND" })), null)
  assert.equal(readAppStartFailure(new Error("The App failed to start")), null)
})

async function mountHostedView(
  t: TestContext,
  onCall: (method: string, input: unknown) => Promise<unknown>,
  { onOpen = () => undefined, listViews = async () => ({}), mounted = true }: {
    readonly onOpen?: (attempt: number) => unknown
    readonly listViews?: () => Promise<unknown>
    /** false: the host connects and does not say yet that it mounted the App. */
    readonly mounted?: boolean
  } = {},
) {
  let openAttempts = 0
  const statusListeners = new Set<(status: unknown) => void>()
  const eventListeners = new Set<(record: unknown) => void>()
  let hostPort: MessagePort | null = null
  const packModule = "@chariox/app-view-host/pack.mjs"
  const { packView } = await import(packModule) as {
    packView: (...args: unknown[]) => Promise<{
      bundle: { files: { body_base64: string }[]; manifest: string; inventory: string; signature: unknown }
      trust: unknown
    }>
  }
  const key = await crypto.subtle.generateKey("Ed25519", true, ["sign", "verify"])
  const packed = await packView(
    { schema: "chariox.app.v2", appContractVersion: 3, publisher: { id: "com.chariox", keyId: "test" }, ui: { entry: "ui/index.html" } },
    { schema: "chariox.app-view-source.v1", rootId: "root", script: "", style: "" },
    key,
  )
  const bytes = unbase64(packed.bundle.files[0]!.body_base64)
  const leaseId = "client-app-" + "a".repeat(32)
  const viewId = "user-app-" + "b".repeat(32)
  const delivery = {
    view_id: leaseId,
    installation_id: "inst-camera",
    generation: "1",
    package_digest: "sha256:" + "1".repeat(64),
    trust: packed.trust,
    tier: { kind: "trusted", allowed_origins: [] },
    bundle: { manifest: packed.bundle.manifest, inventory: packed.bundle.inventory, signature: packed.bundle.signature },
  }
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/", pretendToBeVisual: true })
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Node: globalThis.Node,
    Element: globalThis.Element,
    HTMLButtonElement: globalThis.HTMLButtonElement,
  }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
    HTMLButtonElement: dom.window.HTMLButtonElement,
  })
  const container = dom.window.document.createElement("div")
  dom.window.document.body.appendChild(container)
  const link = {
    send: async <T,>(request: KernelRequest): Promise<T> => {
      const req = request as Record<string, unknown>
      if ("OpenUserAppView" in req) {
        openAttempts += 1
        await onOpen(openAttempts)
        return {
          UserAppViewOpened: {
            view: {
              view_id: viewId,
              installation_id: "inst-camera",
              generation: "1",
            },
          },
        } as T
      }
      if ("ClientAppView" in req) {
        const d = req.ClientAppView as Record<string, unknown>
        if (d.Open) return { ClientAppView: { Opened: delivery } } as T
        if (d.Check) return { ClientAppView: { Valid: { view_id: leaseId, generation: "1" } } } as T
        if (d.Read) {
          const { offset, max_bytes } = d.Read as { offset: number; max_bytes: number }
          const end = Math.min(offset + max_bytes, bytes.length)
          return { ClientAppView: { Chunk: { view_id: leaseId, offset, body_base64: base64(bytes.slice(offset, end)), eof: end === bytes.length } } } as T
        }
        if (d.Close) return { ClientAppView: { Closed: { view_id: leaseId } } } as T
      }
      if ("CallUserAppView" in req) {
        const call = req.CallUserAppView as { method: string; input: unknown }
        if (call.method === "chariox.lease") {
          return { UserAppViewCallResult: { result: { lease_ms: 60_000 } } } as T
        }
        const result = await onCall(call.method, call.input)
        return { UserAppViewCallResult: { result } } as T
      }
      if ("ListUserAppViews" in req) return await listViews() as T
      if ("CloseUserAppView" in req) return { UserAppViewClosed: { view_id: viewId } } as T
      if ("SubscribeUserAppViews" in req) return { AppRequestFailed: { code: "unsupported" } } as T
      return {} as T
    },
    status: () => ({ state: "ready", protocol: 1103 }),
    onStatus: (listener: (status: unknown) => void) => { statusListeners.add(listener); return () => { statusListeners.delete(listener) } },
    onEvent: (listener: (record: unknown) => void) => { eventListeners.add(listener); return () => { eventListeners.delete(listener) } },
    close: async () => {},
  } as unknown as KernelLink
  const navigator = {
    kernels: {
      get: () => ({ byId: { k1: { id: "k1", name: "round-m1", machineName: "round-m1", link: { state: "ready", protocol: 1103 } } } }),
      subscribe: () => () => {},
    },
    openViewLink: () => link,
    requestKernel: (_kernelId: KernelId, request: KernelRequest) => link.send(request),
  } as unknown as Navigator

  const root = createRoot(container)
  // An open port keeps the test process alive, also the one of a page that was replaced.
  const ports = new Set<MessagePort>()
  t.after(async () => {
    for (const open of ports) open.close()
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  await act(async () => {
    root.render(
      <AppViewWindow
        navigator={navigator}
        kernelId={"k1" as KernelId}
        installationId="inst-camera"
        appId="com.chariox.camera"
        title="Camera"
        focused
      />,
    )
  })
  await settle(40)
  let port = null as unknown as MessagePort
  const connected = new WeakSet<HTMLIFrameElement>()
  const hosts = () => Array.from(container.querySelectorAll<HTMLIFrameElement>("iframe[title='App host']"))
  /** Answers the App host frame that no one answered yet; every opening mounts its own. */
  const connectHost = async ({ mounted = true, keep = false }: { readonly mounted?: boolean; readonly keep?: boolean } = {}) => {
    if (!keep) hostPort?.close()
    hostPort = null
    const iframe = hosts().find(frame => !connected.has(frame))
    assert.ok(iframe, "mounts App host iframe")
    connected.add(iframe)
    const pageFrame = dom.window.document.createElement("iframe")
    pageFrame.title = "App"
    const fakeContentDoc = {
      querySelector: (sel: string) => (sel === 'iframe[title="App"]' ? pageFrame : null),
    }
    const fakeContentWindow = {
      postMessage(_msg: unknown, _origin: string, transfer?: Transferable[]) {
        hostPort = (transfer?.[0] as MessagePort | undefined) ?? null
      },
      focus() {},
    }
    Object.defineProperty(iframe, "contentDocument", { configurable: true, value: fakeContentDoc })
    Object.defineProperty(iframe, "contentWindow", { configurable: true, value: fakeContentWindow })
    await act(async () => {
      dom.window.dispatchEvent(new dom.window.MessageEvent("message", {
        data: { type: "chariox.app-host.ready" },
        origin: "https://example.test",
        source: fakeContentWindow as unknown as Window,
      }))
    })
    assert.ok(hostPort, "host handshake transfers MessagePort")
    port = hostPort as MessagePort
    ports.add(port)
    port.start()
    if (mounted) await hostMounted()
  }
  const hostMounted = async () => {
    await act(async () => { port.postMessage({ type: "chariox.app-host.mounted" }) })
    await settle(30)
  }
  await connectHost({ mounted })

  let nextCallId = 0
  const callBackend = (method: string, input: unknown = {}) => new Promise<{ ok: boolean; result?: unknown; error?: { message: string; code?: string } }>(resolve => {
    const id = ++nextCallId
    const onMessage = (event: MessageEvent) => {
      if (event.data?.type === RESULT && event.data?.id === id) {
        port.removeEventListener("message", onMessage)
        resolve(event.data)
      }
    }
    port.addEventListener("message", onMessage)
    port.postMessage({ type: CALL, id, method, input })
  })

  return {
    container,
    connectHost,
    hostMounted,
    hosts,
    callBackend,
    appUpdated: async () => {
      await act(async () => {
        for (const listener of eventListeners) listener({ event: "app_view_generation_changed", data: { installationId: "inst-camera", generation: "2" } })
      })
      await settle(60)
    },
    openAttempts: () => openAttempts,
    linkReady: async () => { await act(async () => { for (const listener of statusListeners) listener({ state: "ready", protocol: 1103 }) }) },
    signalContentReady: async () => {
      await act(async () => { port.postMessage({ type: "chariox.app-host.content-ready" }) })
      await settle(30)
    },
  }
}

test("row 2978: background polling APP_START_RETRY on an already-open App keeps the view alive and recovers on next poll", async t => {
  let attempt = 0
  const { container, callBackend, openAttempts, signalContentReady } = await mountHostedView(t, async method => {
    attempt += 1
    if (attempt <= 2) {
      throw startFailure("APP_START_RETRY", "The App did not finish starting.")
    }
    return { method, status: "live", frames: 2 }
  })
  await signalContentReady()
  assert.ok(!container.querySelector("[data-app-view-failed]"), "ready App shows its view before backoff")

  const failedPoll = await callBackend("view_state")
  await settle(30)
  assert.equal(failedPoll.ok, false, "poll rejection still propagates to the App's own retry loop")
  assert.ok(!container.querySelector("[data-app-view-failed]"), "background view_state APP_START_RETRY does not hide an already-open App")

  const failedChanges = await callBackend("view_changes")
  await settle(30)
  assert.equal(failedChanges.ok, false)
  assert.ok(!container.querySelector("[data-app-view-failed]"), "background view_changes APP_START_RETRY does not hide an already-open App")

  const recoveredPoll = await callBackend("view_state")
  await settle(30)
  assert.equal(recoveredPoll.ok, true, "next poll succeeds once worker restart backoff clears")
  assert.deepEqual(recoveredPoll.result, { method: "view_state", status: "live", frames: 2 })
  assert.ok(!container.querySelector("[data-app-view-failed]"), "window stays ready without reopening")
  assert.equal(openAttempts(), 1, "App did not need to be reopened")
})

test("row 2978: foreground boot call APP_START_RETRY before first content still shows the failure screen", async t => {
  const { container, callBackend } = await mountHostedView(t, async () => {
    throw startFailure("APP_START_RETRY", "The App did not finish starting.")
  })

  const bootResult = await callBackend("view_state")
  await settle(40)
  assert.equal(bootResult.ok, false)
  const failed = container.querySelector("[data-app-view-failed]")
  assert.ok(failed, "boot failure before first content shows failure screen")
  assert.ok((failed.textContent ?? "").includes("The App did not finish starting."))
  assert.deepEqual(Array.from(failed.querySelectorAll("button")).map(button => button.textContent?.trim()), ["Open again"])
})

test("row 2978: pressing Open again after a failed boot call keeps the reason on screen until the App opens", async t => {
  let broken = true
  const { container, connectHost, callBackend, openAttempts, signalContentReady } = await mountHostedView(t, async method => {
    if (broken) throw startFailure("APP_START_RETRY", "Chariox on this machine cannot run Apps until it is reinstalled.")
    return { method, status: "live" }
  })
  const card = () => container.querySelector("[data-app-view-failed]")
  const button = () => card()?.querySelector<HTMLButtonElement>("button") ?? null
  await callBackend("view_state")
  await settle(40)
  assert.ok((card()?.textContent ?? "").includes("cannot run Apps until it is reinstalled"), "the first start names the reason")

  // Still broken: the page of the App must never show through with its own inner code.
  await act(async () => { button()!.click() })
  assert.ok((card()?.textContent ?? "").includes("cannot run Apps until it is reinstalled"), "the reason stays while the App opens")
  assert.equal(button()?.disabled, true, "one press opens once")
  assert.equal(button()?.textContent?.trim(), "Opening…")
  await settle(80)
  assert.equal(openAttempts(), 2)
  await connectHost()
  await callBackend("view_state")
  await settle(40)
  await signalContentReady()
  assert.ok((card()?.textContent ?? "").includes("cannot run Apps until it is reinstalled"), "a second failed start shows the reason again")
  assert.equal(button()?.disabled, false, "and can be tried again")
  assert.equal(button()?.textContent?.trim(), "Open again")

  // Repaired: the card goes when the App shows, not before.
  broken = false
  await act(async () => { button()!.click() })
  await settle(80)
  await connectHost()
  const opened = await callBackend("view_state")
  assert.equal(opened.ok, true)
  assert.ok(card(), "the card waits for the App's own content")
  await signalContentReady()
  await settle(40)
  assert.equal(card(), null, "the App is open and the card is gone")
  assert.equal(openAttempts(), 3)
})

test("row 2978: an App newer than Chariox says so when it opens, and Open again keeps saying so", async t => {
  const sentence = "Chariox on this machine needs an update to run this App."
  const { container } = await mountWindow(
    t,
    async request => {
      if ("OpenUserAppView" in request) throw startFailure("APP_START_UPDATE_MACHINE", sentence, false)
      if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
      return {}
    },
  )
  await settle(60)
  for (let press = 0; press < 2; press += 1) {
    const failed = container.querySelector("[data-app-view-failed]")
    assert.equal(failed?.getAttribute("data-app-view-failure-kind"), "start-failed")
    const text = failed?.textContent ?? ""
    assert.ok(text.includes(sentence), text)
    assert.doesNotMatch(text, INTERNAL_CODE_PATTERN)
    assert.doesNotMatch(text, /Store|publisher|rebuild/i, "nothing sends the person to the wrong side")
    await act(async () => { failed!.querySelector<HTMLButtonElement>("[data-action='retry-app-view']")!.click() })
    await settle(60)
  }
})

test("row 2978: Open again pressed while the page reopens the App by itself opens it once and keeps it", async t => {
  let broken = true
  const asked: ((views: unknown) => void)[] = []
  let answered = false
  const { container, connectHost, callBackend, openAttempts, signalContentReady, linkReady } = await mountHostedView(t, async method => {
    if (broken) throw startFailure("APP_START_RETRY", "The App did not finish starting.")
    return { method, status: "live" }
  }, {
    // Only the first question waits; afterwards the kernel holds the view it opened last.
    listViews: () => answered
      ? Promise.resolve({ UserAppViewsListed: { views: [{ view_id: "user-app-" + "b".repeat(32) }] } })
      : new Promise(resolve => { asked.push(resolve) }),
  })
  await callBackend("view_state")
  await settle(40)
  const card = () => container.querySelector("[data-app-view-failed]")
  assert.ok(card())

  // The link is back: the page asks the kernel whether it still holds the view. Meanwhile the person presses.
  broken = false
  await linkReady()
  await settle(20)
  await act(async () => { card()!.querySelector<HTMLButtonElement>("button")!.click() })
  assert.ok(asked.length > 0, "the page asks before the press")
  answered = true
  await act(async () => { for (const answer of asked) answer({ UserAppViewsListed: { views: [] } }) })
  await settle(80)
  assert.equal(openAttempts(), 2, "one opening answers both")
  const host = container.querySelector("iframe[title='App host']")
  await connectHost()
  await callBackend("view_state")
  await signalContentReady()
  await settle(80)
  assert.equal(card(), null, "the App is open")
  assert.equal(openAttempts(), 2, "and is not opened anew")
  assert.ok(container.querySelector("iframe[title='App host']") === host, "the working view is the same one")
})

test("row 2978: the reason stays on screen when the page tries again by itself", async t => {
  const sentence = "Chariox on this machine cannot run Apps until it is reinstalled."
  let release = () => {}
  const { container, callBackend, linkReady, openAttempts } = await mountHostedView(t, async () => {
    throw startFailure("APP_START_RETRY", sentence)
  }, {
    onOpen: attempt => attempt === 1 ? undefined : new Promise<void>((_resolve, reject) => { release = () => reject(startFailure("APP_START_RETRY", sentence)) }),
    listViews: async () => ({ UserAppViewsListed: { views: [{ view_id: "user-app-" + "b".repeat(32) }] } }),
  })
  await callBackend("view_state")
  await settle(40)
  const shows = (when: string) => {
    const card = container.querySelector("[data-app-view-failed]")
    assert.ok(card?.textContent?.includes(sentence), `the reason is on screen ${when}`)
  }
  shows("after the first start")
  await act(async () => { container.querySelector<HTMLButtonElement>("[data-app-view-failed] button")!.click() })
  await settle(40)
  shows("while the App opens by the press")
  await linkReady()
  await act(async () => { release() })
  await settle(40)
  assert.equal(openAttempts(), 3, "the page tries again by itself")
  shows("while the page tries again by itself")
  await act(async () => { release() })
  await settle(40)
  shows("after that failed too")
  assert.equal(container.querySelector<HTMLButtonElement>("[data-app-view-failed] button")?.disabled, false)
})

test("row 2978: the reason is there although the page opens the App again in the same moment", async t => {
  const sentence = "Chariox on this machine cannot run Apps until it is reinstalled."
  const { container, callBackend, openAttempts } = await mountHostedView(t, async () => {
    throw startFailure("APP_START_RETRY", sentence)
  }, {
    onOpen: attempt => attempt === 1 ? undefined : new Promise<void>(() => {}),
    // The kernel holds the view no more, so its refusal alone makes the page open the next one.
    listViews: async () => ({ UserAppViewsListed: { views: [] } }),
  })
  await callBackend("view_state")
  await settle(40)
  assert.equal(openAttempts(), 2, "the page opens the App again by itself")
  const card = container.querySelector("[data-app-view-failed]")
  assert.ok(card?.textContent?.includes(sentence), "the reason is on screen, not an empty bar")
  assert.equal(card?.querySelector("button")?.textContent?.trim(), "Opening…")
})

test("row 2978: a start that fails before the App's page is mounted keeps its reason", async t => {
  const { container, callBackend, hostMounted } = await mountHostedView(t, async () => {
    throw startFailure("APP_START_RETRY", "The App did not finish starting.")
  }, { mounted: false })
  await callBackend("view_state")
  await settle(40)
  const card = () => container.querySelector("[data-app-view-failed]")
  assert.ok(card()?.textContent?.includes("The App did not finish starting."))
  await hostMounted()
  await settle(40)
  assert.ok(card()?.textContent?.includes("The App did not finish starting."), "the mounted empty page does not take the reason away")
  assert.equal(card()?.querySelector("button")?.disabled, false)
})

test("row 2978: an App updated while its failure is on screen opens like a new one and is judged like a new one", async t => {
  let failure: string | null = "The App exited unexpectedly while starting."
  const { container, callBackend, connectHost, hosts, appUpdated, signalContentReady } = await mountHostedView(t, async method => {
    if (failure) throw startFailure("APP_START_RETRY", failure)
    return { method, status: "live" }
  })
  const card = () => container.querySelector("[data-app-view-failed]")
  await callBackend("view_state")
  await settle(40)
  assert.ok(card()?.textContent?.includes("exited unexpectedly"))

  // The update does not help: its own reason shows, never an empty window.
  failure = "This machine needs Node.js 22 or newer to run this App."
  await appUpdated()
  assert.equal(hosts().length, 1, "nothing waits beside a page that never showed the App")
  await connectHost()
  await callBackend("view_state")
  await signalContentReady()
  await settle(40)
  assert.ok(card()?.textContent?.includes("needs Node.js 22"), "the updated App says why it does not start")

  // The next one does.
  failure = null
  await appUpdated()
  await connectHost()
  await callBackend("view_state")
  await signalContentReady()
  await settle(40)
  assert.equal(card(), null)
  assert.equal(container.querySelector("[data-app-view-window]")?.getAttribute("data-state"), "ready")
})

test("row 2978: a late answer to the replaced page does not cover the updated App", async t => {
  let refuse = () => {}
  let calls = 0
  const { container, callBackend, connectHost, appUpdated } = await mountHostedView(t, method => {
    calls += 1
    if (calls === 1) return Promise.reject(startFailure("APP_START_RETRY", "The App did not finish starting."))
    if (calls === 2) return new Promise((_resolve, reject) => { refuse = () => reject(startFailure("APP_START_RETRY", "The App did not finish starting.")) })
    return Promise.resolve({ method, status: "live" })
  })
  const card = () => container.querySelector("[data-app-view-failed]")
  await callBackend("view_state")
  await settle(40)
  await act(async () => { card()!.querySelector<HTMLButtonElement>("button")!.click() })
  await settle(80)
  await connectHost()
  void callBackend("view_state")
  await settle(40)
  assert.ok(card(), "the reason stays while the App starts")

  await appUpdated()
  await connectHost({ keep: true })
  await settle(80)
  assert.equal(card(), null, "the updated App is on screen")
  await act(async () => { refuse() })
  await settle(40)
  assert.equal(card(), null, "the old page's failure is not the new page's")
  assert.equal(container.querySelector("[data-app-view-window]")?.getAttribute("data-state"), "ready")
})

test("row 2978: an App that was just started is not called stopped while it opens", async t => {
  let opened = 0
  const { container } = await mountWindow(t, async request => {
    if ("OpenUserAppView" in request) {
      opened += 1
      if (opened > 1) return await new Promise(() => {})
      throw startFailure("APP_START_STOPPED", "The App is stopped.", false)
    }
    if ("ControlAppWorker" in request) return { AppWorkerControlled: { installation_id: "inst-camera", phase: "running" } }
    if ("SubscribeUserAppViews" in request) return { AppRequestFailed: { code: "unsupported" } }
    return {}
  })
  await settle(60)
  await act(async () => { container.querySelector<HTMLButtonElement>('button[data-action="start-app-worker"]')!.click() })
  await settle(60)
  assert.equal(opened, 2, "the window opens the started App")
  assert.doesNotMatch(container.textContent ?? "", /The App is stopped/)
})

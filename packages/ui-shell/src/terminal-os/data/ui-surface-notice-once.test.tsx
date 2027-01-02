// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot, type Root } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type ComponentUpdateLine, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus, type OutlineKernel } from "@chariox/terminal-domain"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client/kernel-types"

import type { ComponentUpdates } from "./use-component-updates.js"
import { OpenSoftwareUpdateContext } from "../open-surface-contexts.js"
import { ReloadNotice } from "../reload-notice.js"
import { UiSurface } from "./ui-surface.js"
import { noPresence, type UiPresence } from "../ui-actions/ui-presence.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })

function makeOutlineKernel(id: string, name: string, state: "connected" | "reconnecting", protocol: number): OutlineKernel {
  return {
    id: id as KernelId,
    name,
    shared: false,
    connectivity: { state, protocol },
    availability: { listed: true },
    projects: [],
    roomList: { state: "ready" },
  } as unknown as OutlineKernel
}

interface FakeKernel {
  readonly id: KernelId
  readonly name: string
  protocol: number
  rejectMismatch: boolean
  readonly eventListeners: Set<(event: KernelEventRecord) => void>
  readonly statusListeners: Set<(status: KernelLinkStatus) => void>
  status: KernelLinkStatus
}

function createFakeKernel(id: string, name: string, protocol: number): FakeKernel {
  return {
    id: id as KernelId,
    name,
    protocol,
    rejectMismatch: true,
    eventListeners: new Set(),
    statusListeners: new Set(),
    status: { state: "ready", protocol },
  }
}

function makeNavigator(kernels: Map<KernelId, FakeKernel>) {
  return {
    roomNotice: createStore<string | null>(null),
    openViewLink(kernelId: KernelId): KernelLink {
      const target = kernels.get(kernelId)
      if (!target) throw new Error(`unknown kernel ${kernelId}`)
      return {
        openUiSurface: async () => `sub-${kernelId}`,
        status: () => target.status,
        onStatus: (listener: (status: KernelLinkStatus) => void) => {
          target.statusListeners.add(listener)
          return () => { target.statusListeners.delete(listener) }
        },
        onEvent: (listener: (event: KernelEventRecord) => void) => {
          target.eventListeners.add(listener)
          return () => { target.eventListeners.delete(listener) }
        },
        send: async (req: Record<string, unknown>) => {
          if ("RegisterUiSurface" in req) {
            if (target.rejectMismatch) {
              throw Object.assign(new Error("settings.open: input schema differs"), { code: "ui_action_mismatch" })
            }
            return { UiSurfaceRegistered: { surface_id: `uis-${kernelId}` } }
          }
          return {}
        },
        close: async () => {},
      } as unknown as KernelLink
    },
  }
}

function createDomEnv(t: test.TestContext, sharedLocalStorage?: Map<string, string>, opts: { readonly compact?: boolean } = {}) {
  const dom = new JSDOM(`<!doctype html><html><body><div class="shell" id="host"><textarea data-prompt-input></textarea><div id="root"></div></div></body></html>`, { url: "https://chariox.test/" })
  ;(dom.window as unknown as { matchMedia?: unknown }).matchMedia = (query: string) => ({
    matches: Boolean(opts.compact && query.includes("700px")),
    addEventListener() {},
    removeEventListener() {},
  })
  if (sharedLocalStorage) {
    const storage: Storage = {
      get length() { return sharedLocalStorage.size },
      clear() { sharedLocalStorage.clear() },
      getItem(key: string) { return sharedLocalStorage.has(key) ? sharedLocalStorage.get(key)! : null },
      key(index: number) { return [...sharedLocalStorage.keys()][index] ?? null },
      removeItem(key: string) { sharedLocalStorage.delete(key) },
      setItem(key: string, value: string) { sharedLocalStorage.set(key, String(value)) },
    }
    Object.defineProperty(dom.window, "localStorage", { configurable: true, get: () => storage })
  }
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    StorageEvent: globalThis.StorageEvent,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    StorageEvent: dom.window.StorageEvent,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.mock.method(console, "error", () => {})
  t.mock.method(console, "debug", () => {})
  t.after(async () => {
    Object.assign(globalThis, {
      window: dom.window,
      document: dom.window.document,
      HTMLElement: dom.window.HTMLElement,
      Element: dom.window.Element,
      Node: dom.window.Node,
      StorageEvent: dom.window.StorageEvent,
      IS_REACT_ACT_ENVIRONMENT: true,
    })
    await act(async () => { root.unmount() })
    dom.window.close()
    Object.assign(globalThis, prev)
  })
  return { dom, root, host: dom.window.document.getElementById("host")! }
}

async function renderSurface(
  root: Root,
  host: HTMLElement,
  navigator: ReturnType<typeof makeNavigator>,
  outline: readonly OutlineKernel[],
  opts: {
    readonly updates?: KernelId[]
    readonly onReloadPage?: () => void
    readonly snapshotRoomId?: string
    readonly principal?: string | null
    readonly componentUpdates?: Pick<ComponentUpdates, "view" | "machineIdForKernel" | "reportedForMachine" | "check"> | null
    readonly onOlderMachinesChange?: (kernelIds: ReadonlySet<KernelId>) => void
  } = {},
) {
  const snapshot = opts.snapshotRoomId
    ? ({
        windowId: `win-${opts.snapshotRoomId}`,
        activeRoomId: opts.snapshotRoomId,
        panel: { open: false, pinned: false, width: 280 },
      } as unknown as Parameters<typeof UiSurface>[0]["snapshot"])
    : null
  await act(async () => {
    root.render(
      <OpenSoftwareUpdateContext.Provider value={id => opts.updates?.push(id)}>
        <UiSurface
          ReloadNotice={ReloadNotice}
          panelShows={createStore(null)}
          host={host}
          navigator={navigator}
          outline={outline}
          enabled={true}
          principal={opts.principal}
          {...(opts.componentUpdates !== undefined ? { componentUpdates: opts.componentUpdates } : {})}
          context={null}
          snapshot={snapshot}
          presence={createStore<UiPresence>(noPresence)}
          onOlderMachinesChange={opts.onOlderMachinesChange}
          onReloadPage={opts.onReloadPage ?? (() => {})}
        />
      </OpenSoftwareUpdateContext.Provider>,
    )
  })
  await settle()
}

function makeFakeComponentUpdates(opts: {
  readonly lines?: readonly ComponentUpdateLine[]
  readonly reportedMachines?: ReadonlySet<string>
  readonly onCheck?: () => void
} = {}): Pick<ComponentUpdates, "view" | "machineIdForKernel" | "reportedForMachine" | "check"> {
  const lines = opts.lines ?? []
  return {
    view: { machines: [], lines, count: lines.length },
    machineIdForKernel: id => (id ? `machine-${id}` : null),
    reportedForMachine: machineId => (opts.reportedMachines ? Boolean(machineId && opts.reportedMachines.has(machineId)) : true),
    check: () => { opts.onCheck?.() },
  }
}

function makeUpdateLine(kernelId: string, componentId: string, status: "available" | "manual" | "failed" | "applying" = "available"): ComponentUpdateLine {
  return {
    reportedBy: kernelId as KernelId,
    machineName: kernelId,
    entry: {
      installId: `install-${kernelId}-${componentId}`,
      machineId: `machine-${kernelId}`,
      componentId,
      servingKernelIds: [kernelId as KernelId],
      installedVersion: "0.1.1-staging.1",
      availableVersion: "0.1.3",
      status,
      manualInstruction: null,
      failure: null,
      revision: 1,
    },
  }
}

test("Row 2572: older machine notice never offers Reload, and after X stays gone across reload, another Room, and lost connection", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 2
  const mac = createFakeKernel("mac-1", "Sam's MacBook Pro", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)
  const updates: KernelId[] = []
  let reloads = 0

  // 1) Older machine appears: one small in-flow line, no Reload anywhere, Software Update button present.
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-a",
  })
  const notice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(notice, "older machine notice must appear in dedicated notice row")
  assert.equal(dom.window.document.querySelectorAll(".toast").length, 0, "notice must not float as a .toast box")
  assert.equal(reloads, 0, "older machine must never trigger page reload")
  assert.doesNotMatch(notice.textContent ?? "", /reload/i, "older machine notice must never mention Reload")
  assert.equal(notice.querySelectorAll("[data-action='shell.reload']").length, 0, "older machine notice must not render Reload button")
  assert.ok(notice.querySelector("[data-action='settings.open']"), "older machine notice must offer Software Update")

  // 2) Click X to dismiss.
  const closeBtn = notice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!
  assert.ok(closeBtn, "notice must have an X button")
  await act(async () => { closeBtn.click() })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "notice disappears immediately on X")

  // 3) Reload page (fresh React mount on same browser storage): must NOT come back.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-a",
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "notice must NOT come back after reload")

  // 4) Open another Room: must NOT come back.
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "notice must NOT come back in another Room")

  // 5) Connection lost and comes back (reconnecting -> ready + transport_reconnect_completed + outline bounce): must NOT come back.
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "reconnecting", oldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  await act(async () => {
    mac.status = { state: "reconnecting", reason: "offline" }
    for (const listener of [...mac.statusListeners]) listener(mac.status)
    mac.status = { state: "ready", protocol: oldProtocol }
    for (const listener of [...mac.statusListeners]) listener(mac.status)
    for (const listener of [...mac.eventListeners]) listener({ event: "transport_reconnect_completed" } as never)
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "notice must NOT come back after lost connection and reconnect")

  // 6) Machine updates to a NEW (still older) version -> shows ONCE more, then stays dismissed again.
  const newerOldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  mac.protocol = newerOldProtocol
  mac.status = { state: "ready", protocol: newerOldProtocol }
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", newerOldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  const nextNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(nextNotice, "a new machine version may show the notice once more")
  await act(async () => { nextNotice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click() })
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", newerOldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "new machine version stays dismissed after X and reload")

  // 7) A new version of the PAGE (simulated by mutating stored page protocol from current -> current - 1) shows ONCE more.
  const storageKeys: string[] = []
  for (let i = 0; i < dom.window.localStorage.length; i += 1) {
    const k = dom.window.localStorage.key(i)
    if (k) storageKeys.push(k)
  }
  const seenStorageKey = storageKeys.find(k => (dom.window.localStorage.getItem(k) ?? "").includes(mac.id))
  assert.ok(seenStorageKey, "dismissal must be stored in localStorage keyed per machine and version pair")
  const storedRaw = dom.window.localStorage.getItem(seenStorageKey)!
  assert.ok(storedRaw.includes(String(LOCAL_DAEMON_PROTOCOL_VERSION)), "stored dismissal must include the page protocol version")
  dom.window.localStorage.setItem(seenStorageKey, storedRaw.replaceAll(String(LOCAL_DAEMON_PROTOCOL_VERSION), String(LOCAL_DAEMON_PROTOCOL_VERSION - 1)))
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", newerOldProtocol)], {
    updates,
    onReloadPage: () => { reloads += 1 },
    snapshotRoomId: "room-b",
  })
  assert.ok(dom.window.document.querySelector("[data-reload-notice]"), "a new page version may show the notice once more")
})

test("Row 2572: dismissal syncs to a second open window and suppresses a window opened later", async t => {
  const shared = new Map<string, string>()
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-win", "Studio Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const nav1 = makeNavigator(kernels)
  const nav2 = makeNavigator(kernels)

  const win1 = createDomEnv(t, shared)
  const win2 = createDomEnv(t, shared)

  // Both windows open at the same time and show the notice.
  await renderSurface(win1.root, win1.host, nav1, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  await renderSurface(win2.root, win2.host, nav2, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  assert.ok(win1.dom.window.document.querySelector("[data-reload-notice]"), "window 1 shows notice")
  assert.ok(win2.dom.window.document.querySelector("[data-reload-notice]"), "window 2 shows notice")

  // Dismiss in window 1 -> broadcast StorageEvent to window 2 (as real browsers do across tabs/windows).
  const before = new Map(shared)
  await act(async () => {
    win1.dom.window.document.querySelector<HTMLButtonElement>("[data-reload-notice] button[aria-label='Dismiss notification']")!.click()
  })
  assert.equal(win1.dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "window 1 closed on X")

  const changedKey = [...shared.keys()].find(k => shared.get(k) !== before.get(k))
  assert.ok(changedKey, "dismissal must write to shared localStorage")
  await act(async () => {
    win2.dom.window.dispatchEvent(new win2.dom.window.StorageEvent("storage", {
      key: changedKey,
      oldValue: before.get(changedKey) ?? null,
      newValue: shared.get(changedKey) ?? null,
    }))
  })
  await settle()
  assert.equal(win2.dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "already-open second window must close immediately when first window dismisses")

  // Third window opened later must never show the notice.
  const win3 = createDomEnv(t, shared)
  const nav3 = makeNavigator(kernels)
  await renderSurface(win3.root, win3.host, nav3, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  assert.equal(win3.dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "window opened later must not show already-dismissed notice")
})

test("Row 2572: notice goes away by itself after reading time and does not come back", async t => {
  t.mock.timers.enable({ apis: ["setInterval"] })
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-auto", "Studio Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)

  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  const notice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(notice, "notice initially appears")
  const text = notice.querySelector("span")?.textContent ?? ""
  // Matches Toast's readingTime (6000 + message.length * 50) ms in 500 ms ticks.
  const expectedReadingMs = 6000 + text.length * 50
  // Still visible just before reading time expires.
  await act(async () => { t.mock.timers.tick(expectedReadingMs - 1000) })
  assert.ok(dom.window.document.querySelector("[data-reload-notice]"), "notice remains visible during reading time")

  // Disappears by itself once reading time elapses.
  await act(async () => { t.mock.timers.tick(1500) })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "notice must auto-dismiss after reading time")

  // Reloading after auto-dismiss must NOT bring it back.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "auto-dismissed notice must stay gone after reload")
})

test("Row 2572: three older machines share ONE line with their count and joining machines update it without starting a new one", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const m1 = createFakeKernel("mac-1", "Alpha", oldProtocol)
  const m2 = createFakeKernel("mac-2", "Beta", oldProtocol)
  const m3 = createFakeKernel("mac-3", "Gamma", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[m1.id, m1], [m2.id, m2], [m3.id, m3]])
  const navigator = makeNavigator(kernels)
  const updates: KernelId[] = []

  // First machine connects -> single-machine line.
  await renderSurface(root, host, navigator, [makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol)], { updates })
  const firstEl = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(firstEl, "first older machine shows notice")
  assert.match(firstEl.textContent ?? "", /Alpha/)

  // Second and third older machines connect a moment later -> join the SAME line in place with count 3 and one Software Update button.
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ], { updates })
  const notices = dom.window.document.querySelectorAll("[data-reload-notice]")
  assert.equal(notices.length, 1, "several older machines must render as ONE line")
  assert.ok(notices[0] === firstEl, "joining machines must update the existing notice element in place rather than mounting a new one")
  assert.match(notices[0].textContent ?? "", /\b3\b/, "grouped notice must show the count of older machines")
  assert.doesNotMatch(notices[0].textContent ?? "", /reload/i, "grouped older-machine notice must never mention Reload")
  assert.equal(notices[0].querySelectorAll("[data-action='settings.open']").length, 1, "grouped notice must have ONE Software Update button")

  // Clicking X dismisses ALL three together — never one after another!
  await act(async () => {
    notices[0].querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click()
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "dismissing grouped notice must close all 3 machines at once, not show a second one")

  // Reload with all 3 still connected -> nothing.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ], { updates })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "all 3 machines must stay dismissed after reload")
})

test("Row 2572: when browser storage is refused, notice still shows at most once per loaded page", async t => {
  const { dom, root, host } = createDomEnv(t)
  Object.defineProperty(dom.window, "localStorage", {
    configurable: true,
    get() { throw new Error("SecurityError: storage blocked") },
  })
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-nostore", "Locked Browser", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)

  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  const notice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(notice, "notice shows once even when localStorage throws")
  await act(async () => { notice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click() })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0)

  // Reconnect and refuse again on the same loaded page -> must NOT reappear.
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "reconnecting", oldProtocol)])
  await act(async () => {
    mac.status = { state: "reconnecting", reason: "drop" }
    for (const listener of [...mac.statusListeners]) listener(mac.status)
    mac.status = { state: "ready", protocol: oldProtocol }
    for (const listener of [...mac.statusListeners]) listener(mac.status)
    for (const listener of [...mac.eventListeners]) listener({ event: "transport_reconnect_completed" } as never)
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "storage refused must still suppress repeated notices on the loaded page")
})

test("Row 2572: page older than machine auto-reloads once, then obeys the same dismiss-once and grouping rules", async t => {
  const { dom, root, host } = createDomEnv(t)
  const newerProtocol = LOCAL_DAEMON_PROTOCOL_VERSION + 1
  const m1 = createFakeKernel("new-1", "Server One", newerProtocol)
  const m2 = createFakeKernel("new-2", "Server Two", newerProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[m1.id, m1], [m2.id, m2]])
  const navigator = makeNavigator(kernels)
  let reloads = 0

  // First idle load: auto-reloads once (sets sessionStorage guard).
  await renderSurface(root, host, navigator, [makeOutlineKernel(m1.id, m1.name, "connected", newerProtocol)], {
    onReloadPage: () => { reloads += 1 },
  })
  assert.equal(reloads, 1, "idle older page auto-reloads once")

  // Simulated reload that did not fix the version + second newer machine joins -> ONE Reload line with count 2.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", newerProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", newerProtocol),
  ], {
    onReloadPage: () => { reloads += 1 },
  })
  assert.equal(reloads, 1, "must not auto-reload again after guard is set")
  const notice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(notice, "Reload notice shows when auto-reload did not help")
  assert.match(notice.textContent ?? "", /\b2\b/, "multiple newer machines group into one line with count")
  assert.ok(notice.querySelector("button[data-action='shell.reload']"), "older page notice offers Reload")

  // Dismiss via X -> reload -> stays gone.
  await act(async () => { notice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click() })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0)
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", newerProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", newerProtocol),
  ], {
    onReloadPage: () => { reloads += 1 },
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "dismissed older-page Reload notice must not come back after reload")
})

test("Row 2572: browser-stored dismissal is scoped per person", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-shared-browser", "Studio Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)

  // Person A sees and dismisses the notice.
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], { principal: "person-a" })
  const noticeA = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(noticeA, "person A sees notice once")
  await act(async () => { noticeA.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click() })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0)

  // Person B signing into the same browser still sees the notice once.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], { principal: "person-b" })
  assert.ok(dom.window.document.querySelector("[data-reload-notice]"), "person B must still see the notice once in the same browser")
})

test("Row 2572 point 1: phone 390px uses compact one-row wording, Update button, and truncatable name span", async t => {
  const { dom, root, host } = createDomEnv(t, undefined, { compact: true })
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const m1 = createFakeKernel("mac-p1", "ws1234567", oldProtocol)
  const m2 = createFakeKernel("mac-p2", "Studio Two", oldProtocol)
  const m3 = createFakeKernel("mac-p3", "Studio Three", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[m1.id, m1], [m2.id, m2], [m3.id, m3]])
  const navigator = makeNavigator(kernels)

  await renderSurface(root, host, navigator, [makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol)])
  const single = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(single, "phone notice appears for one older machine")
  assert.equal(single.querySelector(".reload-notice-message")?.textContent, "ws1234567 needs an update")
  assert.equal(single.querySelector(".reload-notice-name")?.textContent, "ws1234567")
  assert.equal(single.querySelector("[data-action='settings.open']")?.textContent, "Update")

  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ])
  const multi = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(multi, "phone notice stays visible for three older machines")
  assert.equal(multi.querySelector(".reload-notice-message")?.textContent, "3 older machines")
  assert.equal(multi.querySelector("[data-action='settings.open']")?.textContent, "Update")

  // Phone without a Software Update button keeps only "X needs an update" / "3 machines need an update" (no dash or trailing note).
  const noChariox = makeFakeComponentUpdates({
    lines: [makeUpdateLine(m1.id, "claude", "available")],
    reportedMachines: new Set([`machine-${m1.id}`, `machine-${m2.id}`, `machine-${m3.id}`]),
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol)], { componentUpdates: noChariox })
  const phoneSingleNoBtn = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(phoneSingleNoBtn)
  assert.equal(phoneSingleNoBtn.querySelector(".reload-notice-message")?.textContent, "ws1234567 needs an update")
  assert.equal(phoneSingleNoBtn.querySelectorAll("[data-action='settings.open']").length, 0)

  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ], { componentUpdates: noChariox })
  const phoneMultiNoBtn = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(phoneMultiNoBtn)
  assert.equal(phoneMultiNoBtn.querySelector(".reload-notice-message")?.textContent, "3 machines need an update")
  assert.equal(phoneMultiNoBtn.querySelectorAll("[data-action='settings.open']").length, 0)
})

test("Row 2572 point 2: Software Update button is only shown when Chariox can be updated there, never a dead end, and never a typed command", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const unpacked = createFakeKernel("mac-unpacked", "Unpacked Box", oldProtocol)
  const setupMac = createFakeKernel("mac-setup", "Setup Box", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[unpacked.id, unpacked], [setupMac.id, setupMac]])
  const navigator = makeNavigator(kernels)
  const updates: KernelId[] = []

  // 1) Machine reports ONLY providers (Claude/Codex/OpenCode), NO Chariox update line -> NO Software Update button, plain half-sentence, no typed command.
  const providersOnly = makeFakeComponentUpdates({
    lines: [
      makeUpdateLine(unpacked.id, "claude", "available"),
      makeUpdateLine(unpacked.id, "codex", "available"),
      makeUpdateLine(unpacked.id, "opencode", "available"),
    ],
    reportedMachines: new Set([`machine-${unpacked.id}`]),
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(unpacked.id, unpacked.name, "connected", oldProtocol)], {
    updates,
    componentUpdates: providersOnly,
  })
  const noButtonNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(noButtonNotice, "older machine still shows its notice even without in-app updater")
  assert.equal(noButtonNotice.querySelectorAll("[data-action='settings.open']").length, 0, "must NOT offer Software Update button when Software Update has no Chariox update for this machine")
  assert.match(noButtonNotice.textContent ?? "", /Unpacked Box.*can't be updated from here/i)
  assert.doesNotMatch(noButtonNotice.textContent ?? "", /--upgrade|curl|npm|brew|install\.sh|chariox-setup/i, "notice must never show a typed command")

  // 2) Mixed group: unpacked first, Setup-installed second (HAS Chariox update line) -> button appears and selects the Setup-installed machine!
  const withSetup = makeFakeComponentUpdates({
    lines: [
      makeUpdateLine(unpacked.id, "claude", "available"),
      makeUpdateLine(setupMac.id, "chariox", "available"),
    ],
    reportedMachines: new Set([`machine-${unpacked.id}`, `machine-${setupMac.id}`]),
  })
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(unpacked.id, unpacked.name, "connected", oldProtocol),
    makeOutlineKernel(setupMac.id, setupMac.name, "connected", oldProtocol),
  ], {
    updates,
    componentUpdates: withSetup,
  })
  const btn = dom.window.document.querySelector<HTMLButtonElement>("[data-reload-notice] [data-action='settings.open']")
  assert.ok(btn, "button appears when at least one older machine can be updated in Software Update")
  await act(async () => { btn.click() })
  assert.deepEqual(updates, [setupMac.id], "clicking Software Update must open the machine that actually has a Chariox update line")

  // 3) Pending report -> does not flash a dead-end button before componentUpdates reports; once Chariox arrives, shows the button.
  await act(async () => { root.render(null) })
  await settle()
  let checks = 0
  const pending = makeFakeComponentUpdates({
    lines: [],
    reportedMachines: new Set(),
    onCheck: () => { checks += 1 },
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(setupMac.id, setupMac.name, "connected", oldProtocol)], {
    updates,
    componentUpdates: pending,
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "waits briefly for Software Update status instead of flashing a dead-end button")
  assert.ok(checks >= 1, "asks componentUpdates to check for Chariox updates on mismatch")
  await renderSurface(root, host, navigator, [makeOutlineKernel(setupMac.id, setupMac.name, "connected", oldProtocol)], {
    updates,
    componentUpdates: withSetup,
  })
  assert.ok(dom.window.document.querySelector("[data-reload-notice] [data-action='settings.open']"), "shows Software Update button once Chariox update line is reported")
})

test("Row 2572 point 3: at most ONE older-machine line per loaded page; later machines stay quiet until next page open", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const m1 = createFakeKernel("mac-first", "First Mac", oldProtocol)
  const m2 = createFakeKernel("mac-second", "Second Mac", oldProtocol)
  const m3 = createFakeKernel("mac-third", "Third Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[m1.id, m1], [m2.id, m2], [m3.id, m3]])
  const navigator = makeNavigator(kernels)

  // First older machine shows and is dismissed.
  await renderSurface(root, host, navigator, [makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol)])
  const firstNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(firstNotice, "first older machine shows once")
  await act(async () => {
    firstNotice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click()
  })
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0)

  // Second and third older machines connect later on the SAME loaded page -> NO second line!
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
  ])
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "second older machine connecting later on the same loaded page must NOT bring up a second line")

  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ])
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "third older machine connecting later on the same loaded page must NOT bring up a third line")

  // Next time the page is opened (fresh mount), m1 stays gone, and m2 + m3 appear ONCE together!
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ])
  const nextPageNotice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(nextPageNotice, "later older machines may appear once the next time the page is opened")
  assert.match(nextPageNotice.textContent ?? "", /\b2\b/, "only the 2 unseen later machines are counted, not the already-dismissed first one")
  await act(async () => {
    nextPageNotice.querySelector<HTMLButtonElement>("button[aria-label='Dismiss notification']")!.click()
  })

  // Reload again -> all three stay gone.
  await act(async () => { root.render(null) })
  await settle()
  await renderSurface(root, host, navigator, [
    makeOutlineKernel(m1.id, m1.name, "connected", oldProtocol),
    makeOutlineKernel(m2.id, m2.name, "connected", oldProtocol),
    makeOutlineKernel(m3.id, m3.name, "connected", oldProtocol),
  ])
  assert.equal(dom.window.document.querySelectorAll("[data-reload-notice]").length, 0, "all three machines stay gone once dismissed")
})

test("Row 2572 point 4: unknown-version mismatch uses plain English without internal jargon", async t => {
  const { dom, root, host } = createDomEnv(t)
  const mac = createFakeKernel("mac-same", "Studio Mac", LOCAL_DAEMON_PROTOCOL_VERSION)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)

  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", LOCAL_DAEMON_PROTOCOL_VERSION)])
  const notice = dom.window.document.querySelector("[data-reload-notice]")
  assert.ok(notice)
  assert.equal(
    notice.querySelector(".reload-notice-message")?.textContent,
    "This page and Studio Mac run different versions, so agents can't open Apps here.",
  )
  assert.doesNotMatch(notice.textContent ?? "", /disagree about the available actions/i)
})

test("Row 2572: ReloadNotice portals into .system-bar-notice-slot on desktop and .phone-controls on phone without marking .shell for a new grid row", async t => {
  // Desktop: portals into .system-bar > .system-bar-notice-slot and sets data-reload-notice on .system-bar, NOT .shell.
  const desktop = createDomEnv(t)
  const header = desktop.dom.window.document.createElement("header")
  header.className = "system-bar"
  const slot = desktop.dom.window.document.createElement("div")
  slot.className = "system-bar-notice-slot"
  header.appendChild(slot)
  desktop.host.prepend(header)

  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-portal", "Studio Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)

  await renderSurface(desktop.root, desktop.host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  assert.ok(slot.querySelector(".reload-notice[data-reload-notice='true']"), "desktop notice must portal into .system-bar-notice-slot")
  assert.equal(header.getAttribute("data-reload-notice"), "true", "desktop .system-bar receives data-reload-notice='true'")
  assert.equal(desktop.host.getAttribute("data-reload-notice"), null, ".shell must NOT receive data-reload-notice (windows must not move)")

  // Phone: portals into .phone-controls and sets data-reload-notice on .phone-controls, keeping left menu & right more buttons free.
  const phone = createDomEnv(t, undefined, { compact: true })
  const controls = phone.dom.window.document.createElement("div")
  controls.className = "phone-controls"
  const menuBtn = phone.dom.window.document.createElement("button")
  menuBtn.className = "bar-button phone-menu-trigger"
  const statusGroup = phone.dom.window.document.createElement("div")
  statusGroup.className = "phone-status-group"
  const moreBtn = phone.dom.window.document.createElement("button")
  moreBtn.className = "bar-button phone-more-trigger"
  statusGroup.appendChild(moreBtn)
  controls.append(menuBtn, statusGroup)
  controls.getBoundingClientRect = () => ({ left: 8, right: 382, top: 8, bottom: 52, width: 374, height: 44, x: 8, y: 8, toJSON() { return {} } }) as DOMRect
  menuBtn.getBoundingClientRect = () => ({ left: 8, right: 52, top: 8, bottom: 52, width: 44, height: 44, x: 8, y: 8, toJSON() { return {} } }) as DOMRect
  moreBtn.getBoundingClientRect = () => ({ left: 344, right: 380, top: 8, bottom: 52, width: 36, height: 44, x: 344, y: 8, toJSON() { return {} } }) as DOMRect
  phone.host.prepend(controls)

  await renderSurface(phone.root, phone.host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)])
  const phoneNotice = controls.querySelector<HTMLElement>(".reload-notice[data-reload-notice='true']")
  assert.ok(phoneNotice, "phone notice must portal into .phone-controls")
  assert.equal(controls.getAttribute("data-reload-notice"), "true", "phone .phone-controls receives data-reload-notice='true'")
  assert.equal(phone.host.getAttribute("data-reload-notice"), null, "phone .shell must NOT receive data-reload-notice (windows must not move)")
  assert.ok(parseFloat(phoneNotice.style.getPropertyValue("--reload-notice-left")) >= 44, "phone notice left offset must clear the left menu button")
  assert.ok(parseFloat(phoneNotice.style.getPropertyValue("--reload-notice-right")) >= 36, "phone notice right offset must clear the right ... button")
})

test("Row 1600: UiSurface reports older-machine mismatches via onOlderMachinesChange from the same source as ReloadNotice and clears when updated", async t => {
  const { dom, root, host } = createDomEnv(t)
  const oldProtocol = LOCAL_DAEMON_PROTOCOL_VERSION - 1
  const mac = createFakeKernel("mac-older-sync", "Studio Mac", oldProtocol)
  const kernels = new Map<KernelId, FakeKernel>([[mac.id, mac]])
  const navigator = makeNavigator(kernels)
  let latestOlder: ReadonlySet<KernelId> = new Set()

  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", oldProtocol)], {
    onOlderMachinesChange: ids => { latestOlder = ids },
  })
  assert.ok(dom.window.document.querySelector("[data-reload-notice]"), "ReloadNotice is shown for older machine")
  assert.deepEqual([...latestOlder], [mac.id], "onOlderMachinesChange exposes the same older machine id")

  // Machine reconnects after upgrading to matching protocol -> both ReloadNotice and older-machine set clear together.
  mac.protocol = LOCAL_DAEMON_PROTOCOL_VERSION
  mac.rejectMismatch = false
  mac.status = { state: "ready", protocol: LOCAL_DAEMON_PROTOCOL_VERSION }
  await act(async () => {
    for (const fn of mac.statusListeners) fn({ state: "connecting" })
    for (const fn of mac.statusListeners) fn(mac.status)
  })
  await renderSurface(root, host, navigator, [makeOutlineKernel(mac.id, mac.name, "connected", LOCAL_DAEMON_PROTOCOL_VERSION)], {
    onOlderMachinesChange: ids => { latestOlder = ids },
  })
  assert.equal(dom.window.document.querySelector("[data-reload-notice]"), null, "ReloadNotice clears after update")
  assert.deepEqual([...latestOlder], [], "onOlderMachinesChange clears after update")
})

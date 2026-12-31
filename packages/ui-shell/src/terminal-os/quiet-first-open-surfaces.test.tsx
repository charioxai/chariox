// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  desktopAppsResource,
  roomsOf,
  startNavigator,
  type ClientStorage,
  type KernelId,
  type KernelLink,
  type KernelsState,
  type Navigator,
  type OutlineKernel,
  type PersonAssistantRow,
  type RoomsState,
} from "@chariox/terminal-domain"
import { initialShellState, type WindowTab } from "@chariox/terminal-os-model"

import { DataProvider } from "./data/data-context.js"
import { StoreWindow } from "./programs/store-window.js"
import SettingsNotificationsPage from "./settings-notifications.js"
import { AssistantsWindow } from "./assistants/assistants-window.js"
import { ExtensionsWindow } from "./programs/extensions-window.js"

const kid = (v: string) => v as KernelId

function storeOf<T>(initial: T) {
  let value = initial
  const listeners = new Set<() => void>()
  return {
    get: () => value,
    subscribe: (fn: () => void) => { listeners.add(fn); return () => { listeners.delete(fn) } },
    set(next: T) { value = next; for (const fn of listeners) fn() },
  }
}

const emptyKernelsState = (): KernelsState => ({ order: [], byId: {} }) as unknown as KernelsState
const emptyMemoryStorage = (): ClientStorage => {
  const map = new Map<string, unknown>()
  return {
    read: (key: { readonly name: string }) => map.get(key.name),
    write: (key: { readonly name: string }, value: unknown) => { map.set(key.name, value); return { ok: true } },
    remove: (key: { readonly name: string }) => { map.delete(key.name) },
  } as unknown as ClientStorage
}

const listedConnectedKernel = (id: KernelId, name: string): OutlineKernel => ({
  id,
  name,
  shared: false,
  availability: { listed: true, kind: "local", unreachableReason: null },
  connectivity: { state: "connected", reason: null, protocol: 1063, sinceMs: 0 },
  defaultWorkspaceId: null,
  capabilities: { canCreateRooms: true, canListWorkspaces: true },
}) as unknown as OutlineKernel

const sampleAssistant = (kernelId: KernelId, machine: string): PersonAssistantRow => ({
  id: "asst-1",
  kernel_id: kernelId,
  machine,
  unreachable: false,
  name: "Desk helper",
  is_default: true,
  default_since_ms: 1_000,
  status: "idle",
  provider: "claude",
  model: "claude-opus-4-6",
  account_profile: null,
  last_active_ms: 1_000,
  session_id: null,
  agent_id: null,
})

test("StoreWindow treats failed directory as its own retryable state, never flashing Connect a machine, and uses Try again on catalog failure", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  const kernels = storeOf(emptyKernelsState())
  let refreshCount = 0
  let catalogMode: "hang" | "fail" = "hang"
  const navigator = {
    directoryPhase: dir,
    kernels,
    refreshDirectory: async () => { refreshCount += 1 },
    requestKernel: () => catalogMode === "fail"
      ? Promise.reject(new Error("store offline"))
      : new Promise(() => {}),
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => { root.unmount() }); host.remove() })

  await act(async () => {
    root.render(
      <StoreWindow
        navigator={navigator}
        kernels={[]}
        initialKernelId={null}
        compact={false}
        openApp={() => {}}
      />,
    )
  })
  assert.equal(host.querySelector("[data-store-no-machine]") === null, true, "must not flash Connect a machine while directory is loading")
  assert.ok(host.querySelector("[data-store-loading='true'][data-deferred-loading='true']") !== null, "renders deferred Store loader while directory loads")

  // Directory failed: must render plain error + Try again, never false "Connect a machine" and never spin forever.
  await act(async () => { dir.set({ state: "failed", reason: "directory unavailable" }) })
  assert.equal(host.querySelector("[data-store-no-machine]") === null, true, "must never show Connect a machine when directory fails")
  assert.equal(host.querySelector("[data-store-loading='true']") === null, true, "clears Store loading state when directory fails")
  const dirAlert = host.querySelector("[role='alert']")
  const dirRetry = host.querySelector<HTMLButtonElement>("[data-action='store-retry']")
  assert.ok(dirAlert !== null, "renders alert when Store directory fails")
  assert.match(dirAlert.textContent ?? "", /Couldn’t load the Store\./)
  assert.ok(dirRetry !== null && dirRetry.textContent?.trim() === "Try again", "offers Try again when Store directory fails")

  await act(async () => { dirRetry.click() })
  assert.equal(refreshCount, 1, "Try again invokes navigator.refreshDirectory()")

  // Settled empty: real Connect a machine renders once directory is ready with zero machines.
  await act(async () => { dir.set({ state: "ready" }) })
  assert.equal(host.querySelector("[data-action='store-retry']") === null, true, "clears directory error once ready")
  assert.ok(host.querySelector("[data-store-no-machine]") !== null, "shows Connect a machine once directory settles with no machines")

  // Recovery with a real machine: cold catalog load carries deferred-loading, and catalog error uses Try again.
  const k1 = listedConnectedKernel(kid("k-store"), "Mac Mini")
  await act(async () => {
    root.render(
      <StoreWindow
        navigator={navigator}
        kernels={[k1]}
        initialKernelId={k1.id}
        compact={false}
        openApp={() => {}}
      />,
    )
  })
  assert.ok(host.querySelector("[data-store-loading='true'][data-deferred-loading='true']") !== null, "cold catalog load carries data-deferred-loading=true")
  assert.match(host.textContent ?? "", /Loading Store…/)

  catalogMode = "fail"
  const k2 = listedConnectedKernel(kid("k-store-2"), "Studio")
  await act(async () => {
    root.render(
      <StoreWindow
        navigator={navigator}
        kernels={[k2]}
        initialKernelId={k2.id}
        compact={false}
        openApp={() => {}}
      />,
    )
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  const catalogRetry = host.querySelector<HTMLButtonElement>("[data-action='store-retry']")
  assert.ok(host.querySelector("[data-store-error]") !== null, "renders catalog error text")
  assert.ok(catalogRetry !== null && catalogRetry.textContent?.trim() === "Try again", "Store catalog error button reads Try again (not Retry)")
})

test("SettingsNotificationsPage treats failed directory as its own retryable state and recovers cleanly after Try again", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  let refreshCount = 0
  const navigator = {
    directoryPhase: dir,
    kernels: storeOf(emptyKernelsState()),
    refreshDirectory: async () => { refreshCount += 1 },
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => { root.unmount() }); host.remove() })

  const dataStore = createDataStore({ principal: "owner-1", persistence: null })
  const renderWith = async (kernels: readonly OutlineKernel[]) => {
    await act(async () => {
      root.render(
        <DataProvider store={dataStore}>
          <SettingsNotificationsPage
            navigator={navigator}
            kernels={kernels}
            storage={emptyMemoryStorage()}
            principal="owner-1"
          />
        </DataProvider>,
      )
    })
  }

  await renderWith([])
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.ok(host.querySelector("[data-notifications-loading='true'][data-deferred-loading='true']") !== null)

  // Directory failed: plain sentence + Try again, never false "Connect a machine".
  await act(async () => { dir.set({ state: "failed", reason: "directory unavailable" }) })
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/, "must not show Connect a machine when directory fails")
  assert.equal(host.querySelector("[data-notifications-loading='true']") === null, true, "clears loading state when directory fails")
  const notifAlert = host.querySelector("[data-notifications-error]")
  const notifRetry = host.querySelector<HTMLButtonElement>("[data-action='notifications-retry']")
  assert.ok(notifAlert !== null && notifAlert.getAttribute("role") === "alert")
  assert.match(notifAlert.textContent ?? "", /Couldn’t load App notifications\./)
  assert.ok(notifRetry !== null && notifRetry.textContent?.trim() === "Try again")

  await act(async () => { notifRetry.click() })
  assert.equal(refreshCount, 1, "Try again invokes navigator.refreshDirectory()")

  // Recovering with a listed machine + installed app shows the real notification card with no failure notice.
  const k1 = listedConnectedKernel(kid("k-notif"), "Mac Mini")
  await act(async () => {
    dataStore.put(desktopAppsResource, k1.id, undefined, [
      { installationId: "inst-todo", appId: "com.chariox.todo", name: "ToDo", icon: null },
    ])
    dir.set({ state: "ready" })
  })
  await renderWith([k1])
  assert.equal(host.querySelector("[data-notifications-error]") === null, true, "clears failure notice after recovery")
  assert.ok(host.querySelector("[data-app-rule-row='com.chariox.todo']") !== null, "renders real app notification card after recovery")

  // Settled empty: real Connect a machine copy renders only when directory is ready and empty.
  await renderWith([])
  assert.match(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.equal(host.querySelector("[data-notifications-loading='true']") === null, true)
})

test("AssistantsWindow treats failed directory and failed machine rooms as retryable states, never flashing No assistants yet", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  const k1 = listedConnectedKernel(kid("k-asst"), "Studio")
  const rooms = storeOf({
    [k1.id]: {
      projects: [],
      rooms: [],
      phase: { state: "loading" },
    },
  } as unknown as RoomsState)
  let refreshCount = 0
  const reconnected: KernelId[] = []
  const navigator = {
    directoryPhase: dir,
    kernels: storeOf(emptyKernelsState()),
    rooms,
    launch: storeOf({ byKernel: {} }),
    stops: { turns: storeOf([]) },
    prompts: {
      creationIssues: storeOf({}),
      pending: storeOf([]),
      failures: storeOf([]),
      settingRefusals: storeOf([]),
      shown: () => {},
      dismissFailure: () => {},
    },
    refreshDirectory: async () => { refreshCount += 1 },
    reconnectKernel: (id: KernelId) => { reconnected.push(id) },
  } as unknown as Navigator
  const tab: WindowTab = { id: "win-asst", kind: "feature", feature: "assistants", title: "Assistants" } as unknown as WindowTab
  const prevRaf = window.requestAnimationFrame
  const prevCaf = window.cancelAnimationFrame
  window.requestAnimationFrame = cb => Number(setTimeout(() => cb(Date.now()), 0))
  window.cancelAnimationFrame = id => clearTimeout(id)
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => {
    act(() => { root.unmount() })
    host.remove()
    window.requestAnimationFrame = prevRaf
    window.cancelAnimationFrame = prevCaf
  })

  const renderAssistants = async (assistants: readonly PersonAssistantRow[]) => {
    await act(async () => {
      root.render(
        <AssistantsWindow
          tab={tab}
          navigator={navigator}
          kernels={[k1]}
          assistants={assistants}
          selectedKey={null}
          focused={true}
          onSelect={() => {}}
          onCreate={() => {}}
          onSetDefault={() => {}}
          sessionFor={() => null}
        />,
      )
    })
  }

  await renderAssistants([])
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/)
  assert.doesNotMatch(host.textContent ?? "", /No assistant selected/)
  assert.equal(host.querySelectorAll("[data-assistants-loading='true'][data-deferred-loading='true']").length, 2)

  // Case 1: directory failed while rooms settled -> plain failed sentence + Try again (never "No assistants yet" or "No assistant selected").
  await act(async () => {
    dir.set({ state: "failed", reason: "directory unavailable" })
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "ready" },
      },
    } as unknown as RoomsState)
  })
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/, "directory failure must not claim No assistants yet")
  assert.doesNotMatch(host.textContent ?? "", /No assistant selected/, "directory failure must not claim No assistant selected")
  assert.equal(host.querySelector("[data-assistants-loading='true']") === null, true, "clears Assistants loading state when directory fails")
  assert.ok(host.querySelector("[data-assistants-panel-error]") !== null, "panel shows failed line instead of empty text")
  const asstAlert = host.querySelector("[data-assistants-error]")
  const asstRetry = host.querySelector<HTMLButtonElement>("[data-action='assistants-retry']")
  assert.ok(asstAlert !== null && asstAlert.getAttribute("role") === "alert")
  assert.match(asstAlert.textContent ?? "", /Couldn’t load assistants\./)
  assert.ok(asstRetry !== null && asstRetry.textContent?.trim() === "Try again")

  await act(async () => { asstRetry.click() })
  assert.equal(refreshCount, 1, "Try again invokes navigator.refreshDirectory() on directory failure")

  // Case 2: directory ready, machine rooms failed -> plain failed sentence + Try again invokes navigator.reconnectKernel(k1.id).
  await act(async () => {
    dir.set({ state: "ready" })
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "failed", reason: "connection lost" },
      },
    } as unknown as RoomsState)
  })
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/, "rooms failure must not claim No assistants yet")
  assert.doesNotMatch(host.textContent ?? "", /No assistant selected/, "rooms failure must not claim No assistant selected")
  const roomsRetry = host.querySelector<HTMLButtonElement>("[data-action='assistants-retry']")
  assert.ok(roomsRetry !== null && roomsRetry.textContent?.trim() === "Try again")
  await act(async () => { roomsRetry.click() })
  assert.deepEqual(reconnected, [k1.id], "Try again invokes navigator.reconnectKernel() for failed machine rooms")

  // Recovery after Try again: rooms ready + assistant row -> failure notice clears and real assistant renders.
  await act(async () => {
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "ready" },
      },
    } as unknown as RoomsState)
  })
  await renderAssistants([sampleAssistant(k1.id, k1.name)])
  assert.equal(host.querySelector("[data-assistants-error]") === null, true, "clears failure notice once assistant loads")
  assert.ok(host.querySelector("[data-assistant-item]") !== null, "renders real assistant row after recovery")

  // Loading rooms while directory ready still waits quietly.
  await act(async () => {
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "loading" },
      },
    } as unknown as RoomsState)
  })
  await renderAssistants([])
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/)

  // Once k1 rooms settle ready with 0 assistants, real empty state renders.
  await act(async () => {
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "ready" },
      },
    } as unknown as RoomsState)
  })
  assert.match(host.textContent ?? "", /No assistants yet\./)
  assert.match(host.textContent ?? "", /No assistant selected/)
  assert.equal(host.querySelector("[data-assistants-loading='true']") === null, true)
})

test("ExtensionsWindow defers placeholder visibility while Room apps are not yet known", async t => {
  const k1 = kid("k-ext")
  const rooms = storeOf({
    [k1]: {
      projects: [],
      rooms: [{ id: "room-1", alias: "Room 1" }],
      phase: { state: "ready" },
    },
  } as unknown as RoomsState)
  const navigator = {
    rooms,
    data: {
      subscribe: () => () => {},
      view: () => ({ state: "missing" }),
    },
    watchKernelResource: () => () => {},
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => { root.unmount() }); host.remove() })

  await act(async () => {
    root.render(
      <ExtensionsWindow
        navigator={navigator}
        shell={initialShellState()}
        kernelId={k1}
        title="Extensions"
        current={true}
        open={() => {}}
      />,
    )
  })
  assert.ok(host.querySelector("[data-extensions-window][data-deferred-loading='true']") !== null, "marks Extensions placeholder deferred while room apps have not answered")

  await act(async () => {
    rooms.set({
      [k1]: {
        projects: [],
        rooms: [],
        phase: { state: "ready" },
      },
    } as unknown as RoomsState)
  })
  assert.equal(host.querySelector("[data-extensions-window][data-deferred-loading='true']") === null, true, "clears deferred marker once noRoomConfirmed")
})

test("AssistantsWindow Try again retries a failed Room-list read on a real startNavigator whose link is already ready", async t => {
  const k1 = listedConnectedKernel(kid("k-live"), "Live Machine")
  type FakeLinkStatus = { readonly state: "connecting" } | { readonly state: "ready"; readonly protocol: number }
  const statusListeners = new Set<(next: FakeLinkStatus) => void>()
  let status: FakeLinkStatus = { state: "connecting" }
  let snapshotReads = 0
  let failSnapshot = true
  const link: KernelLink = {
    status: () => status,
    onStatus: (fn: (next: FakeLinkStatus) => void) => { statusListeners.add(fn); return () => { statusListeners.delete(fn) } },
    onEvent: () => () => {},
    send: async (request: Record<string, unknown>) => {
      if ("GetRoomListSnapshot" in request) {
        snapshotReads += 1
        if (failSnapshot) throw new Error("temporary room list failure")
        return {
          RoomListSnapshot: {
            snapshot: {
              schema_version: 14,
              inventory_version: "v2",
              structural_version: "s1",
              activity_revision: "a1",
              sessions_total: 0,
              projects: [],
              sessions: [],
              assistants: [],
            },
          },
        }
      }
      return {}
    },
    watchRoomList: async () => {},
    close: async () => {},
  } as unknown as KernelLink

  const navigator = startNavigator({
    directory: {
      list: async () => [{ kernelId: k1.id, displayName: k1.name, machineName: k1.name, issuer: "local" as const, presence: "online" as const }],
      onChanged: () => () => {},
    },
    openKernelLink: () => link,
    // Keep backoff timers parked so recovery can ONLY happen via clicking Try again.
    schedule: () => () => {},
    retryDelaysMs: [60_000],
    jitter: d => d,
  })
  t.after(() => navigator.close())

  // Let directory settle, then bring link ready so initial GetRoomListSnapshot fails while link stays ready.
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)) })
  await act(async () => {
    status = { state: "ready", protocol: 1063 }
    for (const fn of statusListeners) fn(status)
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(snapshotReads, 1)
  assert.equal(roomsOf(navigator.rooms.get(), k1.id).phase.state, "failed")

  const tab: WindowTab = { id: "win-asst-live", kind: "feature", feature: "assistants", title: "Assistants" } as unknown as WindowTab
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => { root.unmount() }); host.remove() })

  await act(async () => {
    root.render(
      <AssistantsWindow
        tab={tab}
        navigator={navigator}
        kernels={[k1]}
        assistants={[]}
        selectedKey={null}
        focused={true}
        onSelect={() => {}}
        onCreate={() => {}}
        onSetDefault={() => {}}
        sessionFor={() => null}
      />,
    )
  })

  const retryBtn = host.querySelector<HTMLButtonElement>("[data-action='assistants-retry']")
  assert.ok(retryBtn !== null && retryBtn.textContent?.trim() === "Try again", "shows Try again when real Navigator rooms read failed on a ready link")
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/)

  // Now allow the next GetRoomListSnapshot to succeed and press Try again (with backoff timers parked).
  failSnapshot = false
  await act(async () => {
    retryBtn.click()
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  assert.equal(snapshotReads, 2, "clicking Try again on a ready link immediately sends a new GetRoomListSnapshot")
  assert.equal(roomsOf(navigator.rooms.get(), k1.id).phase.state, "ready", "real Navigator settles rooms phase to ready after Try again")
  assert.equal(host.querySelector("[data-assistants-error]") === null, true, "clears Assistants error once real Navigator recovers")
  assert.match(host.textContent ?? "", /No assistants yet\./, "settled empty state appears only after real recovery")
})

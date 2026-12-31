// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type ClientStorage, type KernelId, type KernelsState, type Navigator, type OutlineKernel, type RoomsState } from "@chariox/terminal-domain"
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

test("StoreWindow stays quiet with data-deferred-loading while directory or catalog loads, never flashing Connect a machine", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  const kernels = storeOf(emptyKernelsState())
  const navigator = {
    directoryPhase: dir,
    kernels,
    requestKernel: () => new Promise(() => {}),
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

  await act(async () => { dir.set({ state: "failed", reason: "directory unavailable" }) })
  assert.ok(host.querySelector("[data-store-no-machine]") !== null, "shows fallback rather than spinning forever when directory fails")
  assert.equal(host.querySelector("[data-store-loading='true']") === null, true, "clears Store loading state when directory fails")

  await act(async () => { dir.set({ state: "ready" }) })
  assert.ok(host.querySelector("[data-store-no-machine]") !== null, "shows Connect a machine once directory settles with no machines")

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
})

test("SettingsNotificationsPage stays quiet while directory loads and only shows Connect a machine once settled empty", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  const navigator = {
    directoryPhase: dir,
    kernels: storeOf(emptyKernelsState()),
  } as unknown as Navigator
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(() => { act(() => { root.unmount() }); host.remove() })

  const dataStore = createDataStore({ principal: "owner-1", persistence: null })
  await act(async () => {
    root.render(
      <DataProvider store={dataStore}>
        <SettingsNotificationsPage
          navigator={navigator}
          kernels={[]}
          storage={emptyMemoryStorage()}
          principal="owner-1"
        />
      </DataProvider>,
    )
  })
  assert.doesNotMatch(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.ok(host.querySelector("[data-notifications-loading='true'][data-deferred-loading='true']") !== null)

  await act(async () => { dir.set({ state: "failed", reason: "directory unavailable" }) })
  assert.match(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.equal(host.querySelector("[data-notifications-loading='true']") === null, true, "clears App notifications loading state when directory fails")

  await act(async () => { dir.set({ state: "ready" }) })
  assert.match(host.textContent ?? "", /Connect a machine to manage App notifications/)
  assert.equal(host.querySelector("[data-notifications-loading='true']") === null, true)
})

test("AssistantsWindow stays quiet while directory or machine rooms load, never flashing No assistants yet", async t => {
  const dir = storeOf<{ state: "loading" | "ready" | "failed"; reason?: string }>({ state: "loading" })
  const k1 = listedConnectedKernel(kid("k-asst"), "Studio")
  const rooms = storeOf({
    [k1.id]: {
      projects: [],
      rooms: [],
      phase: { state: "loading" },
    },
  } as unknown as RoomsState)
  const navigator = {
    directoryPhase: dir,
    kernels: storeOf(emptyKernelsState()),
    rooms,
  } as unknown as Navigator
  const tab: WindowTab = { id: "win-asst", kind: "feature", feature: "assistants", title: "Assistants" } as unknown as WindowTab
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
      />,
    )
  })
  assert.doesNotMatch(host.textContent ?? "", /No assistants yet/)
  assert.doesNotMatch(host.textContent ?? "", /No assistant selected/)
  assert.equal(host.querySelectorAll("[data-assistants-loading='true'][data-deferred-loading='true']").length, 2)

  // Directory failed and rooms settled: must show fallback, never spin on "Loading assistants…".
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
  assert.match(host.textContent ?? "", /No assistants yet\./)
  assert.equal(host.querySelector("[data-assistants-loading='true']") === null, true, "clears Assistants loading state when directory fails")

  // Restore loading rooms and verify directory ready still waits for rooms.
  await act(async () => {
    dir.set({ state: "ready" })
    rooms.set({
      [k1.id]: {
        projects: [],
        rooms: [],
        phase: { state: "loading" },
      },
    } as unknown as RoomsState)
  })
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

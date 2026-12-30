// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import {
  createDataStore,
  type KernelId,
  type KernelLink,
  type KernelRequest,
  type Navigator,
  type OutlineKernel,
} from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { useComponentUpdates } from "./data/use-component-updates.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { SoftwareUpdate } from "./software-update.js"

function Harness({ navigator, outline, selected }: {
  readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly selected: OutlineKernel
}) {
  const updates = useComponentUpdates(navigator, outline)
  return (
    <SelectedMachineContext.Provider value={{ kernel: selected, select: () => {} }}>
      <SoftwareUpdate updates={updates} />
    </SelectedMachineContext.Provider>
  )
}

test("SoftwareUpdate does not flash 'No machine reports its updates yet.' while a connected machine is answering its first check", async t => {
  const kernelId = "k-main" as KernelId
  let resolveUpdates!: (value: unknown) => void
  const pendingUpdates = new Promise(resolve => { resolveUpdates = resolve })

  const link: KernelLink = {
    kernelId,
    status: () => ({ state: "ready", protocol: 1051 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async <T,>(req: KernelRequest): Promise<T> => {
      if ("ListComponentUpdates" in req) return (await pendingUpdates) as T
      return {} as T
    },
  }
  const navigator = { openViewLink: () => link } as unknown as Navigator
  const outline: readonly OutlineKernel[] = [{
    id: kernelId,
    name: "box-main",
    machineName: "box-main",
    shared: false,
    connectivity: { state: "connected", protocol: 1051 },
  } as unknown as OutlineKernel]

  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <Harness navigator={navigator} outline={outline} selected={outline[0]!} />
      </DataProvider>,
    )
  })

  assert.doesNotMatch(host.textContent ?? "", /No machine reports its updates yet\./, "must not flash false empty sentence while first ListComponentUpdates is in flight")
  assert.ok(host.querySelector("[data-update-empty]") === null)

  await act(async () => {
    resolveUpdates({
      ComponentUpdates: {
        entries: [{
          install_id: "chariox-main",
          machine_id: "machine-main",
          component_id: "chariox",
          installed_version: "0.1.3",
          available_version: "0.1.4",
          status: "available",
          manual_instruction: null,
          failure: null,
          serving_kernel_ids: [kernelId],
          revision: 1,
        }],
      },
    })
    await new Promise(resolve => setTimeout(resolve, 20))
  })

  assert.match(host.textContent ?? "", /Chariox 0\.1\.3 → 0\.1\.4/)
  assert.doesNotMatch(host.textContent ?? "", /No machine reports its updates yet\./)
})

test("SoftwareUpdate still reports when an offline machine has never reported updates", async t => {
  const kernelId = "k-off" as KernelId
  const navigator = { openViewLink: () => { throw new Error("offline kernel must not open view link") } } as unknown as Navigator
  const outline: readonly OutlineKernel[] = [{
    id: kernelId,
    name: "laptop-off",
    machineName: "laptop-off",
    shared: false,
    connectivity: { state: "unreachable", reason: "offline" },
  } as unknown as OutlineKernel]

  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <Harness navigator={navigator} outline={outline} selected={outline[0]!} />
      </DataProvider>,
    )
  })

  assert.equal(host.querySelector("[data-update-empty]")?.textContent, "No machine reports its updates yet.")
})

test("SoftwareUpdate stops waiting and shows empty copy when a connected machine's update read rejects", async t => {
  const kernelId = "k-fail" as KernelId
  let rejectUpdates!: (error: Error) => void
  let calls = 0
  const firstRead = new Promise<never>((_resolve, reject) => { rejectUpdates = reject })

  const link: KernelLink = {
    kernelId,
    status: () => ({ state: "ready", protocol: 1051 }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async <T,>(req: KernelRequest): Promise<T> => {
      if ("ListComponentUpdates" in req) {
        calls += 1
        if (calls === 1) return (await firstRead) as T
        throw new Error("updates read refused")
      }
      return {} as T
    },
  }
  const navigator = { openViewLink: () => link } as unknown as Navigator
  const outline: readonly OutlineKernel[] = [{
    id: kernelId,
    name: "box-fail",
    machineName: "box-fail",
    shared: false,
    connectivity: { state: "connected", protocol: 1051 },
  } as unknown as OutlineKernel]

  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <Harness navigator={navigator} outline={outline} selected={outline[0]!} />
      </DataProvider>,
    )
  })

  assert.ok(host.querySelector("[data-update-empty]") === null, "stays quiet while first read is in flight")

  await act(async () => {
    rejectUpdates(new Error("updates read refused"))
    await new Promise(resolve => setTimeout(resolve, 20))
  })

  assert.equal(
    host.querySelector("[data-update-empty]")?.textContent,
    "No machine reports its updates yet.",
    "must not stay on the loading mark forever when ListComponentUpdates rejects",
  )
})

test("SoftwareUpdate stops spinning when a connected machine's view link never becomes ready (cal1 rv4986 #2)", async t => {
  t.mock.timers.enable({ apis: ["setTimeout"] })
  const kernelId = "k-unready" as KernelId
  const link: KernelLink = {
    kernelId,
    status: () => ({ state: "connecting" }),
    onStatus: () => () => {},
    onEvent: () => () => {},
    watchRoomList: async () => {},
    watchResources: async () => [],
    watchSession: async () => {},
    unwatchSession: async () => {},
    close: async () => {},
    send: async () => { throw new Error("must not send while view link is not ready") },
  }
  const navigator = { openViewLink: () => link } as unknown as Navigator
  const outline: readonly OutlineKernel[] = [{
    id: kernelId,
    name: "box-unready",
    machineName: "box-unready",
    shared: false,
    connectivity: { state: "connected", protocol: 1051 },
  } as unknown as OutlineKernel]

  const data = createDataStore({ principal: "person-1", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <Harness navigator={navigator} outline={outline} selected={outline[0]!} />
      </DataProvider>,
    )
  })

  // Advance past the 15 s reader limit.
  await act(async () => { t.mock.timers.tick(15_001) })
  assert.equal(
    host.querySelector("[data-update-empty]")?.textContent,
    "No machine reports its updates yet.",
    "connected machine whose view link never becomes ready must stop waiting after the 15 s limit instead of spinning forever",
  )
})

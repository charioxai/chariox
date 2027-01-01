// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })
import { createDataStore, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingSettings as ToolLoadingValue } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { SelectedMachineContext } from "./selected-machine.js"
import { ToolLoadingSettings } from "./tool-loading-settings.js"

const wait = (ms: number) => act(async () => { await new Promise(done => setTimeout(done, ms)) })

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

const kernel = (state: "connected" | "offline" = "connected", protocol = 1051): OutlineKernel => ({
  id: "k1" as KernelId,
  name: "Workstation",
  machineName: "Workstation",
  lastSeenAt: null,
  connectivity: state === "connected" ? { state: "connected", protocol } : { state: "offline" },
  connectivityLabel: state === "connected" ? "Connected" : "Offline",
  machinePresence: state === "connected" ? "online" : "stopped",
  availability: state === "connected"
    ? { machineUp: true, shown: true, listed: true }
    : { machineUp: false, shown: false, listed: false },
  roomList: { state: "ready" },
  unreadAgentCount: 0,
  projects: [],
})

async function mountToolLoading(
  t: test.TestContext,
  service: KernelToolLoading,
  machine: OutlineKernel = kernel("connected"),
) {
  const store = createDataStore({ principal: "person", persistence: null })
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: machine, select: () => {} }}>
          <ToolLoadingSettings service={service} kernels={[machine]} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  return { host, store }
}

test("ToolLoadingSettings keeps both Agent tools rows mounted with empty values while initial read is pending, then fills in place", async t => {
  const supportsGate = deferred<boolean>()
  const readGate = deferred<ToolLoadingValue>()
  const service: KernelToolLoading = {
    supports: () => supportsGate.promise,
    read: () => readGate.promise,
    write: async (_id, _target, mode) => mode,
  }

  const { host } = await mountToolLoading(t, service)

  const section = host.querySelector<HTMLElement>("[data-tool-loading-settings]")
  assert.ok(section !== null, "Agent tools section stays mounted during cold read so Account below does not jump")
  const assistant = host.querySelector<HTMLButtonElement>("[data-assistant-tool-loading-choice]")
  const roomAgent = host.querySelector<HTMLButtonElement>("[data-room-agent-tool-loading-choice]")
  assert.ok(assistant !== null && roomAgent !== null, "both choice rows stand at their final slots on frame 0")
  assert.equal(assistant.disabled, true)
  assert.equal(roomAgent.disabled, true)
  assert.equal(assistant.querySelector(".nav-row-count")?.textContent, "")
  assert.equal(roomAgent.querySelector(".nav-row-count")?.textContent, "")
  assert.doesNotMatch(section.textContent ?? "", /Ready upfront|Load as needed|Loading|Checking/)

  // Slow read (> loaderDelayMs): calm "Loading…" appears in each row without moving rows.
  await wait(loaderDelayMs + 50)
  assert.equal(assistant.querySelector(".nav-row-count")?.textContent, "Loading…", "slow Assistant row shows calm Loading…")
  assert.equal(roomAgent.querySelector(".nav-row-count")?.textContent, "Loading…", "slow Room agent row shows calm Loading…")

  await act(async () => { supportsGate.resolve(true) })
  await act(async () => { readGate.resolve({ assistant: "on_demand", roomAgent: "upfront" }) })
  await wait(15)

  assert.equal(host.querySelector("[data-assistant-tool-loading-choice]"), assistant, "same Assistant row populates in place")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice]"), roomAgent, "same Room agent row populates in place")
  assert.equal(assistant.disabled, false)
  assert.equal(roomAgent.disabled, false)
  assert.equal(assistant.getAttribute("data-value"), "on_demand")
  assert.equal(roomAgent.getAttribute("data-value"), "upfront")
  assert.equal(assistant.querySelector(".nav-row-count")?.textContent, "Load as needed")
  assert.equal(roomAgent.querySelector(".nav-row-count")?.textContent, "Ready upfront")
})

test("ToolLoadingSettings does not flash blank rows on an older machine (< 1051) while support check is slow", async t => {
  const supportsGate = deferred<boolean>()
  const service: KernelToolLoading = {
    supports: () => supportsGate.promise,
    read: async () => ({ assistant: "upfront", roomAgent: "on_demand" }),
    write: async (_id, _target, mode) => mode,
  }

  const { host } = await mountToolLoading(t, service, kernel("connected", 1041))
  assert.ok(host.querySelector("[data-tool-loading-settings]") === null, "older machine (< 1051) must not flash blank rows while supports() is pending")

  await act(async () => { supportsGate.resolve(false) })
  await wait(15)
  assert.ok(host.querySelector("[data-tool-loading-settings]") === null, "unsupported kernel stays hidden")
})

test("ToolLoadingSettings surfaces supports() and read() failures with Try again and recovers cleanly to both modes", async t => {
  let failSupports = true
  let failRead = false
  let supportsCalls = 0
  let readCalls = 0
  let mode: ToolLoadingValue = { assistant: "upfront", roomAgent: "on_demand" }
  const service: KernelToolLoading = {
    supports: async () => {
      supportsCalls++
      if (failSupports) throw new Error("schema timeout")
      return true
    },
    read: async () => {
      readCalls++
      if (failRead) throw new Error("config timeout")
      return mode
    },
    write: async (_id, _target, next) => next,
  }

  const { host } = await mountToolLoading(t, service)
  await wait(25)

  // 1. supports() failure must NOT leave blank rows forever: shows error + Try again.
  const err1 = host.querySelector("[data-tool-loading-error]")
  assert.ok(err1 !== null, "supports() failure renders error row instead of stuck blank rows")
  assert.doesNotMatch(host.textContent ?? "", /Ready upfront|Load as needed/, "failed read never renders default values")
  const retry1 = host.querySelector<HTMLButtonElement>("[data-action='retry-tool-loading']")
  assert.ok(retry1 !== null, "error row offers Try again")

  // 2. Retry succeeds supports() but fails read() -> still shows error + Try again.
  failSupports = false
  failRead = true
  await act(async () => { retry1.click() })
  await wait(25)
  assert.equal(supportsCalls, 2)
  assert.equal(readCalls, 1)
  assert.ok(host.querySelector("[data-tool-loading-error]") !== null, "read() failure renders error row")

  // 3. Retry succeeds read() -> shows known values (upfront / on_demand).
  failRead = false
  const retry2 = host.querySelector<HTMLButtonElement>("[data-action='retry-tool-loading']")!
  await act(async () => { retry2.click() })
  await wait(25)
  assert.ok(host.querySelector("[data-tool-loading-error]") === null)
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice] .nav-row-count")?.textContent, "Load as needed")
})

test("ToolLoadingSettings stays hidden when disconnected with no remembered value", async t => {
  const service: KernelToolLoading = {
    supports: async () => true,
    read: async () => ({ assistant: "upfront", roomAgent: "on_demand" }),
    write: async (_id, _target, mode) => mode,
  }

  const { host } = await mountToolLoading(t, service, kernel("offline"))
  assert.ok(host.querySelector("[data-tool-loading-settings]") === null)
})

test("row 3236: ToolLoadingSettings runs supports and read in one RTT on protocol >= 1051, caches support across reopen, and commits in-flight reads after unmount", async t => {
  const store = createDataStore({ principal: "person-3236", persistence: null })
  const supportsGate = deferred<boolean>()
  const readGate = deferred<ToolLoadingValue>()
  let supportsCalls = 0
  let readCalls = 0
  let stallNext = false
  const service: KernelToolLoading = {
    supports: () => {
      supportsCalls++
      if (stallNext) return new Promise<boolean>(() => {})
      return supportsGate.promise
    },
    read: () => {
      readCalls++
      if (stallNext) return new Promise<ToolLoadingValue>(() => {})
      return readGate.promise
    },
    write: async (_id, _target, mode) => mode,
  }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => { root.unmount() }); host.remove() })

  const machine = kernel("connected", 1100)
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: machine, select: () => {} }}>
          <ToolLoadingSettings service={service} kernels={[machine]} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })

  // Both supports() and read() must be in flight together in one RTT before supports() resolves.
  assert.equal(supportsCalls, 1, "supports() called once")
  assert.equal(readCalls, 1, "read() must start in the same RTT as supports() on protocol >= 1051")

  // Close Settings > Machines before either resolves, then let both resolve after unmount.
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  stallNext = true
  await act(async () => {
    supportsGate.resolve(true)
    readGate.resolve({ assistant: "upfront", roomAgent: "on_demand" })
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
    await Promise.resolve()
  })

  // Reopen with stalled reads -> Frame 1 paints remembered choices immediately without re-asking supports() or showing Loading….
  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <SelectedMachineContext.Provider value={{ kernel: machine, select: () => {} }}>
          <ToolLoadingSettings service={service} kernels={[machine]} />
        </SelectedMachineContext.Provider>
      </DataProvider>,
    )
  })
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "reopen paints remembered Assistant tools on Frame 1")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice] .nav-row-count")?.textContent, "Load as needed", "reopen paints remembered Room agent tools on Frame 1")
  assert.equal(supportsCalls, 1, "confirmed support is cached across reopen instead of re-querying schema")
})

test("row 3236: slow ToolLoadingSettings read (earlyRead and readOnce) from an earlier mount cannot overwrite a newer mount's read", async t => {
  const store = createDataStore({ principal: "person-3236-seq", persistence: null })
  const supportsGate = deferred<boolean>()
  const slowEarlyRead = deferred<ToolLoadingValue>()
  const slowSecondRead = deferred<ToolLoadingValue>()
  let readCalls = 0
  const service: KernelToolLoading = {
    supports: () => supportsGate.promise,
    read: () => {
      readCalls += 1
      if (readCalls === 1) return slowEarlyRead.promise
      if (readCalls === 2) return Promise.resolve({ assistant: "on_demand", roomAgent: "upfront" })
      if (readCalls === 3) return slowSecondRead.promise
      return Promise.resolve({ assistant: "upfront", roomAgent: "upfront" })
    },
    write: async (_id, _target, mode) => mode,
  }

  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { store.close(); await act(async () => { root.unmount() }); host.remove() })

  const machine = kernel("connected", 1100)
  const renderOpen = () => root.render(
    <DataProvider store={store}>
      <SelectedMachineContext.Provider value={{ kernel: machine, select: () => {} }}>
        <ToolLoadingSettings service={service} kernels={[machine]} />
      </SelectedMachineContext.Provider>
    </DataProvider>,
  )

  // 1. Mount #1 starts supports() + slow earlyRead (#1).
  await act(async () => {
    renderOpen()
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(readCalls, 1, "earlyRead #1 started")

  // 2. Close before earlyRead #1 resolves; supports() settles true, then Mount #2 opens and fast readOnce (#2) commits.
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  await act(async () => {
    supportsGate.resolve(true)
    await Promise.resolve(); await Promise.resolve()
  })
  await act(async () => {
    renderOpen()
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Load as needed", "mount #2 shows newer assistant mode")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "mount #2 shows newer room agent mode")

  // 3. Slow earlyRead #1 resolves late with stale values -> must be dropped.
  await act(async () => {
    slowEarlyRead.resolve({ assistant: "upfront", roomAgent: "on_demand" })
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Load as needed", "late earlyRead must not overwrite newer assistant mode")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "late earlyRead must not overwrite newer room agent mode")

  // 4. Close + reopen -> slow readOnce #3 starts; close + reopen -> fast readOnce #4 commits; then slow readOnce #3 resolves late -> dropped.
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  await act(async () => {
    renderOpen()
    await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(readCalls, 3, "slow readOnce #3 started")
  await act(async () => { root.render(<DataProvider store={store}><div /></DataProvider>) })
  await act(async () => {
    renderOpen()
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "mount #4 shows latest assistant mode")
  await act(async () => {
    slowSecondRead.resolve({ assistant: "on_demand", roomAgent: "on_demand" })
    await Promise.resolve(); await Promise.resolve(); await Promise.resolve()
  })
  assert.equal(host.querySelector("[data-assistant-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "late readOnce #3 must not overwrite newer assistant mode")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice] .nav-row-count")?.textContent, "Ready upfront", "late readOnce #3 must not overwrite newer room agent mode")
})

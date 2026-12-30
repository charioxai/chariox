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
import { SelectedMachineContext } from "./selected-machine.js"
import { ToolLoadingSettings } from "./tool-loading-settings.js"

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

const kernel = (state: "connected" | "offline" = "connected"): OutlineKernel => ({
  id: "k1" as KernelId,
  name: "Workstation",
  machineName: "Workstation",
  lastSeenAt: null,
  connectivity: state === "connected" ? { state: "connected", protocol: 1051 } : { state: "offline" },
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

  await act(async () => { supportsGate.resolve(true) })
  await act(async () => { readGate.resolve({ assistant: "on_demand", roomAgent: "upfront" }) })
  await act(async () => { await new Promise(done => setTimeout(done, 10)) })

  assert.equal(host.querySelector("[data-assistant-tool-loading-choice]"), assistant, "same Assistant row populates in place")
  assert.equal(host.querySelector("[data-room-agent-tool-loading-choice]"), roomAgent, "same Room agent row populates in place")
  assert.equal(assistant.disabled, false)
  assert.equal(roomAgent.disabled, false)
  assert.equal(assistant.getAttribute("data-value"), "on_demand")
  assert.equal(roomAgent.getAttribute("data-value"), "upfront")
  assert.equal(assistant.querySelector(".nav-row-count")?.textContent, "Load as needed")
  assert.equal(roomAgent.querySelector(".nav-row-count")?.textContent, "Ready upfront")
})

test("ToolLoadingSettings hides the section once an older kernel reports unsupported", async t => {
  const supportsGate = deferred<boolean>()
  const service: KernelToolLoading = {
    supports: () => supportsGate.promise,
    read: async () => ({ assistant: "upfront", roomAgent: "on_demand" }),
    write: async (_id, _target, mode) => mode,
  }

  const { host } = await mountToolLoading(t, service)
  assert.ok(host.querySelector("[data-tool-loading-settings]") !== null)

  await act(async () => { supportsGate.resolve(false) })
  await act(async () => { await new Promise(done => setTimeout(done, 10)) })
  assert.ok(host.querySelector("[data-tool-loading-settings]") === null, "unsupported kernel hides Agent tools")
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

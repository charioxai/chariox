// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createStore, type AgentRef, type KernelId, type Navigator, type OutlineKernel, type RoomBanner } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"

import { RemoteJobsContext } from "./data/remote-jobs-context.js"
import { RoomWork } from "./room-work.js"
import { runShellUiAction, shellUiControl, type ShellUiContext } from "./ui-actions/shell-ui-actions.js"
import { shellUiDeclarations } from "./ui-actions/shell-ui-catalogue.js"

test("the person's click on Run on a VM moves the waiting command, and the button is named as the person's alone", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div class="shell"><div id="app"></div></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const started: unknown[] = []
  const host = { start: async (agent: AgentRef, processId: string) => { started.push([agent.sessionId, processId]) }, place: async () => {} }
  const agent = { kernelId: "k", sessionId: "r", agentId: "a" } as AgentRef
  const job: RoomBanner = { id: "job:p", label: "Queued", text: "cargo build", processId: "p", remoteAvailable: true }
  const navigator = { prompts: { queueChanges: createStore<readonly []>([]) } } as unknown as Navigator
  await act(async () => root.render(<RemoteJobsContext.Provider value={host}><RoomWork navigator={navigator} agent={agent} name="Beta" banners={[job]} /></RemoteJobsContext.Provider>))
  const button = (action: string) => dom.window.document.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)!
  assert.equal(button("run-queued-job-remotely").getAttribute("aria-label"), "Run on a VM now: cargo build")
  assert.equal(button("run-queued-job-remotely").getAttribute("data-ui-action"), "machine.acquire")
  assert.equal(button("stop-queued-job").getAttribute("data-ui-action"), "room.job")
  assert.equal(shellUiControl("machine.acquire", {}), "dock:menu")
  await act(async () => button("run-queued-job-remotely").click())
  assert.deepEqual(started, [["r", "p"]])
})

test("room.job offers an agent no paid machine, and stops a command only when asked to stop it", async () => {
  const kernel = {
    id: "k1" as KernelId, name: "b3", machineName: null, lastSeenAt: null, connectivity: { state: "connected", protocol: 1060 },
    connectivityLabel: "", machinePresence: "online", availability: { listed: true }, roomList: "ready", unreadAgentCount: 0,
    projects: [{ id: "p1", name: "Work", pinned: false, rooms: [{ room: { kernelId: "k1", id: "r1", title: "Build", projectId: "p1", status: "idle", agentCount: 1 }, agents: [{ id: "a1", name: "Ada" }], workflows: [] }] }],
  } as unknown as OutlineKernel
  const done: string[] = []
  const context = {
    state: initialShellState(), change: () => {}, outline: [kernel], currentKernel: kernel,
    navigator: { requestKernel: async (_kernel: KernelId, request: object) => { done.push(Object.keys(request)[0]!); return { SessionProcessesStopped: {} } } },
  } as unknown as ShellUiContext
  const job = shellUiDeclarations.find(declaration => declaration.name === "room.job")!
  assert.deepEqual((job.inputSchema.properties as unknown as { readonly action?: { readonly enum?: readonly string[] } }).action?.enum, ["show_in_machines", "stop"])
  const invoke = async (action: string) => runShellUiAction(context, "room.job", { room: "Build", process_id: "job-1", action })
  await assert.rejects(invoke("run_remotely"), { code: "invalid_input" })
  assert.deepEqual(done, [], "the command still waits")
  assert.deepEqual(await invoke("stop"), { room: "Build", process_id: "job-1", stopped: true })
  assert.deepEqual(done, ["StopSessionProcesses"])
})

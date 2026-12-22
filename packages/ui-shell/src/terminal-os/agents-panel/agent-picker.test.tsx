// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, fireEvent, render } from "@testing-library/react"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "../data/data-context.js"
import { createAppChromeBridge, type AppPickedAgent } from "../programs/app-view-chrome-bridge.js"
import { useAppAgentPick } from "../programs/use-app-agent-pick.js"
import { AgentPicker } from "./agent-picker.js"

test.afterEach(cleanup)

const here = "k-here" as KernelId, away = "k-away" as KernelId
const still = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
const kernel = (id: KernelId, name: string) => ({ id, name, machineName: name, presence: "online", machinePresence: "online", link: { state: "ready", protocol: 1051 }, connectivity: { state: "connected", protocol: 1051 }, heartbeatAt: null, lastSeenAt: null })
const agent = (kernelId: KernelId, roomId: string, id: string, name: string, hidden = false) =>
  ({ kernelId, roomId, id, agentRef: name, name, provider: "claude", model: null, role: "agent", status: "idle", working: false, unread: false, hidden, location: null, slice: null, runsOnKernelId: null, createdAtMs: 1, lastPromptAtMs: 1 })
const room = (kernelId: KernelId, id: string, title: string) =>
  ({ kernelId, id, title, projectId: null, status: "idle", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] })
const assistant = (id: string, name: string, agentId: string) =>
  ({ assistant_id: id, name, is_default: true, provider: "claude", model: "m", created_at_ms: 1, thread: { session_id: `room-of-${id}`, agent_id: agentId } })

const navigator = {
  directoryPhase: still({ state: "ready" }),
  kernels: still({ order: [here, away], byId: { [here]: kernel(here, "Laptop"), [away]: kernel(away, "Server") } }),
  rooms: still({
    [here]: { phase: { state: "ready" }, projects: [], rooms: [room(here, "r1", "Launch")] },
    [away]: { phase: { state: "ready" }, projects: [], rooms: [room(away, "r9", "Infra")] },
  }),
  agents: still({
    [here]: { r1: [agent(here, "r1", "a1", "Planner"), agent(here, "r1", "a2", "Writer"), agent(here, "r1", "a3", "Shelved", true)] },
    [away]: { r9: [agent(away, "r9", "a9", "Deployer")] },
  }),
  assistants: still({ [here]: [assistant("s1", "Ada", "a-ada")], [away]: [assistant("s9", "Bob", "a-bob")] }),
  prompts: { pendingDeletes: still([]) },
} as unknown as Navigator
const store = createDataStore({ principal: "person-1", persistence: null })

function open() {
  const chosen: (AppPickedAgent | null)[] = []
  render(<DataProvider store={store}><AgentPicker navigator={navigator} kernelId={here} appName="Todo" phone={false} done={agent => chosen.push(agent)} /></DataProvider>)
  const names = () => [...document.querySelectorAll("[data-agent] strong, [data-assistant] strong")].map(name => name.textContent)
  return { chosen, names }
}

test("the list holds the agents and Assistants of the App's own machine, without the ones the person hid", () => {
  const { names } = open()
  assert.equal(document.querySelector("[role=dialog]")?.getAttribute("aria-label"), "Choose an agent for Todo")
  assert.deepEqual(names().sort(), ["Ada", "Planner", "Writer"])
})

test("search narrows the list, and a click gives the App that one agent", () => {
  const { chosen, names } = open()
  fireEvent.input(document.querySelector(".agents-search input")!, { target: { value: "wri" } })
  assert.deepEqual(names(), ["Writer"])
  fireEvent.click(document.querySelector("[data-agent]")!)
  assert.deepEqual(chosen, [{ id: "a2", kind: "agent", name: "Writer", roomId: "r1", roomName: "Launch" }])
})

test("an Assistant is chosen by the agent behind it", () => {
  const { chosen } = open()
  fireEvent.click(document.querySelector("[data-assistant]")!)
  assert.deepEqual(chosen, [{ id: "a-ada", kind: "assistant", name: "Ada", roomId: "room-of-s1", roomName: "" }])
})

test("Esc and a click beside the list choose nobody", () => {
  const { chosen } = open()
  fireEvent.keyDown(document.body, { key: "Escape" })
  fireEvent.click(document.querySelector("[data-agent-picker-scrim]")!)
  assert.deepEqual(chosen, [null, null])
})

test("the App's call waits for the person, a second one is refused, and closing the window answers with nobody", async () => {
  let pickAgent!: () => Promise<AppPickedAgent | null>
  let returned = 0
  function Window() {
    const pick = useAppAgentPick({ navigator, kernelId: here, appName: "Todo", phone: false, onClosed: () => { returned += 1 } })
    pickAgent = pick.pickAgent
    return pick.agentPicker
  }
  const view = render(<DataProvider store={store}><Window /></DataProvider>)
  const callbacks = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  const call = createAppChromeBridge({ ...callbacks, onPickAgent: () => pickAgent() }).wrapCall(async method => { throw new Error(`${method} left the window`) })

  const first = call("chariox.ui.pickAgent", {})
  await assert.rejects(call("chariox.ui.pickAgent", {}), { code: "AGENT_PICK_OPEN" })
  await view.findByRole("dialog")
  fireEvent.click(document.querySelector("[data-agent]")!)
  assert.equal((await first as { agent: AppPickedAgent }).agent.id, "a1")
  assert.equal(document.querySelector("[role=dialog]"), null)
  assert.equal(returned, 1, "the App's page takes the keyboard back")

  const second = call("chariox.ui.pickAgent", {})
  await view.findByRole("dialog")
  view.unmount()
  assert.deepEqual(await second, { agent: null })

  const untrusted = createAppChromeBridge(callbacks).wrapCall(async () => null)
  await assert.rejects(untrusted("chariox.ui.pickAgent", {}), { code: "AGENT_PICK_NOT_ALLOWED" })
})

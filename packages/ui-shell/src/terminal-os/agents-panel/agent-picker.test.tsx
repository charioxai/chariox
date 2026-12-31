// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import { createDataStore, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { appAgentPermissionsResource } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { DataProvider } from "../data/data-context.js"
import { createAppChromeBridge, type AppKnownAgent, type AppPickedAgent, type AppRecipient } from "../programs/app-view-chrome-bridge.js"
import { useAppAgentPick } from "../programs/use-app-agent-pick.js"
import { AgentPicker } from "./agent-picker.js"

test.afterEach(cleanup)

const here = "k-here" as KernelId, away = "k-away" as KernelId, theirs = "k-theirs" as KernelId
const still = <T,>(value: T) => ({ get: () => value, subscribe: () => () => {} })
const kernel = (id: KernelId, name: string) => ({ id, name, machineName: name, presence: "online", machinePresence: "online", link: { state: "ready", protocol: 1051 }, connectivity: { state: "connected", protocol: 1051 }, heartbeatAt: null, lastSeenAt: null })
const agent = (kernelId: KernelId, roomId: string, id: string, name: string, hidden = false) =>
  ({ kernelId, roomId, id, agentRef: name, name, provider: "claude", model: null, role: "agent", status: "idle", working: false, unread: false, hidden, location: null, slice: null, runsOnKernelId: null, createdAtMs: 1, lastPromptAtMs: 1 })
const room = (kernelId: KernelId, id: string, title: string) =>
  ({ kernelId, id, title, projectId: null, status: "idle", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] })
const assistant = (id: string, name: string, agentId: string) =>
  ({ assistant_id: id, name, is_default: true, provider: "claude", model: "m", created_at_ms: 1, thread: { session_id: `room-of-${id}`, agent_id: agentId } })

const kept = new Map<string, "always" | "deny">()
const sent: Record<string, unknown>[] = []
let refuses = false, apart = false
const answers = async (_kernel: KernelId, request: Record<string, any>) => {
  const set = request.SetAppAgentPermission
  if (set) {
    sent.push(set)
    if (refuses) throw new Error("the machine is gone")
    if (apart) return { AppRequestFailed: { code: "unauthorized" } }
    kept.set(set.agent_id, set.decision)
  }
  return { AppAgentPermissions: { installation_id: "app-todo", permissions: [...kept].map(([agent_id, decision]) => ({ agent_id, agent_name: "", decision, decided_at_ms: 1 })) } }
}
let store = createDataStore({ principal: "person-1", persistence: null })
test.beforeEach(() => { kept.clear(); sent.length = 0; refuses = false; apart = false; store = createDataStore({ principal: "person-1", persistence: null }) })

const navigator = {
  requestKernel: answers,
  directoryPhase: still({ state: "ready" }),
  kernels: still({ order: [here, away, theirs], byId: { [here]: kernel(here, "Laptop"), [away]: kernel(away, "Server"), [theirs]: { ...kernel(theirs, "Their Mac"), shared: true } } }),
  rooms: still({
    [here]: { phase: { state: "ready" }, projects: [], rooms: [room(here, "r1", "Launch")] },
    [away]: { phase: { state: "ready" }, projects: [], rooms: [room(away, "r9", "Infra")] },
    [theirs]: { phase: { state: "ready" }, projects: [], rooms: [room(theirs, "r7", "Guests")] },
  }),
  agents: still({
    [here]: { r1: [agent(here, "r1", "a1", "Planner"), agent(here, "r1", "a2", "Writer"), agent(here, "r1", "a3", "Shelved", true)] },
    [away]: { r9: [agent(away, "r9", "a9", "Deployer")] },
    [theirs]: { r7: [agent(theirs, "r7", "a7", "Their helper")] },
  }),
  assistants: still({ [here]: [assistant("s1", "Ada", "a-ada")], [away]: [assistant("s9", "Bob", "a-bob")] }),
  prompts: { pendingDeletes: still([]) },
} as unknown as Navigator

const click = (selector: string) => fireEvent.click(document.querySelector(selector)!)
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

function open(known?: AppKnownAgent) {
  const chosen: (AppPickedAgent | null)[] = []
  render(<DataProvider store={store}><AgentPicker navigator={navigator} kernelId={here} installationId="app-todo" appName="Todo" phone={false} known={known} done={agent => { if (agent?.kind === "workflow") assert.fail("unexpected workflow"); chosen.push(agent) }} /></DataProvider>)
  const names = () => [...document.querySelectorAll("[data-agent] strong, [data-assistant] strong")].map(name => name.textContent)
  return { chosen, names }
}

test("the list holds the agents and Assistants of all the person's own machines, without hidden ones and other people's", () => {
  const { names } = open()
  assert.equal(document.querySelector("[role=dialog]")?.getAttribute("aria-label"), "Choose an agent for Todo")
  assert.deepEqual(names().sort(), ["Ada", "Bob", "Deployer", "Planner", "Writer"])
  assert.equal(document.querySelector("[data-one-machine]"), null, "the machine filter is offered")
})

test("an agent on another machine is named with it, and picking it stores permission directly", async () => {
  const { chosen } = open()
  await settle()
  fireEvent.input(document.querySelector(".agents-search input")!, { target: { value: "deploy" } })
  const label = "Deployer in Infra on Server"
  apart = true
  click("[data-agent]")
  await settle()
  assert.equal(document.querySelector("[data-agent-pick-question]"), null, "no second confirmation dialog")
  assert.equal(document.querySelector("[role=alert]")?.textContent, "Todo’s machine isn’t connected to your account, so it can’t reach Server. Connect it first, or choose an agent on its own machine.")
  assert.equal(chosen.length, 0)
  apart = false
  click("[data-agent]")
  await settle()
  assert.deepEqual(sent.at(-1), { installation_id: "app-todo", agent_id: "a9", decision: "always", machine: { machine_id: away, agent_label: label } })
  assert.deepEqual(chosen, [{ id: "a9", kind: "agent", name: "Deployer", roomId: "r9", roomName: "Infra", machineId: away, machineName: "Server" }])
})

test("search narrows the list, and a click gives the App that one agent", async () => {
  kept.set("a2", "always")
  const { chosen, names } = open()
  await settle()
  fireEvent.input(document.querySelector(".agents-search input")!, { target: { value: "wri" } })
  assert.deepEqual(names(), ["Writer"])
  fireEvent.click(document.querySelector("[data-agent]")!)
  assert.deepEqual(chosen, [{ id: "a2", kind: "agent", name: "Writer", roomId: "r1", roomName: "Launch" }], "allowed before: no extra kernel write")
  assert.deepEqual(sent, [])
})

test("picking an agent stores always permission directly without a second question, and surfaces save failure inline", async () => {
  kept.set("a1", "deny")
  const { chosen } = open()
  await settle()

  refuses = true
  click('[data-agent="a1"], [data-agent]')
  await settle()
  assert.equal(document.querySelector("[data-agent-pick-question]"), null, "no second confirmation dialog")
  assert.ok(document.querySelector("[data-agent-picker]"), "the picker stays open on save failure")
  assert.equal(document.querySelector("[role=alert]")?.textContent, "Your choice couldn’t be saved. Try again.")
  assert.equal(chosen.length, 0)

  refuses = false
  click('[data-agent="a1"], [data-agent]')
  await settle()
  assert.deepEqual(sent.at(-1), { installation_id: "app-todo", agent_id: "a1", decision: "always" })
  assert.deepEqual(chosen.map(agent => agent?.id), ["a1"])
})

test("closing the picker decides nothing; clicking an Assistant stores permission directly", async () => {
  const { chosen } = open()
  await settle()
  fireEvent.keyDown(document.body, { key: "Escape" })
  assert.deepEqual([chosen, sent], [[null], []])
  click("[data-assistant]")
  await settle()
  assert.equal(document.querySelector("[data-agent-pick-question]"), null)
  assert.deepEqual(sent, [{ installation_id: "app-todo", agent_id: "a-ada", decision: "always" }])
  assert.deepEqual(chosen.at(-1), { id: "a-ada", kind: "assistant", name: "Ada", roomId: "room-of-s1", roomName: "" })
})

test("an agent the App knows returns at once only when already allowed; otherwise the picker list stays open for a real click", async () => {
  const first = open({ id: "a9", machineId: "k-away" })
  await settle()
  assert.equal(document.querySelector("[data-agent-pick-question]"), null, "no second question")
  assert.ok(document.querySelector("[data-agent-picker]"), "unpermitted known agent shows the list instead of auto-granting")
  assert.equal(first.chosen.length, 0)
  assert.equal(sent.length, 0)
  fireEvent.input(document.querySelector(".agents-search input")!, { target: { value: "deploy" } })
  click("[data-agent]")
  await settle()
  assert.equal(first.chosen[0]?.id, "a9")
  cleanup()

  const again = open({ id: "a9", machineId: "k-away" })
  await settle()
  assert.deepEqual(again.chosen.map(agent => agent?.machineName), ["Server"])
  cleanup()

  // The same id on the App's own machine is another agent.
  const gone = open({ id: "a9" })
  await settle()
  assert.deepEqual(gone.chosen, [])
  assert.ok(gone.names().includes("Deployer"))
})

test("an Assistant is chosen by the agent behind it", async () => {
  kept.set("a-ada", "always")
  const { chosen } = open()
  await settle()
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
  let pickAgent!: () => Promise<AppRecipient | null>
  let returned = 0
  function Window() {
    const pick = useAppAgentPick({ navigator, kernelId: here, installationId: "app-todo", appName: "Todo", phone: false, onClosed: () => { returned += 1 } })
    pickAgent = pick.pickAgent
    return pick.agentPicker
  }
  const view = render(<DataProvider store={store}><Window /></DataProvider>)
  const callbacks = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  const call = createAppChromeBridge({ ...callbacks, onPickAgent: () => pickAgent() }).wrapCall(async method => { throw new Error(`${method} left the window`) })

  kept.set("a1", "always")
  const first = call("chariox.ui.pickAgent", {})
  await assert.rejects(call("chariox.ui.pickAgent", {}), { code: "AGENT_PICK_OPEN" })
  await view.findByRole("dialog")
  await settle()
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

test("row 2046: AgentPicker reads and writes app agent permissions through the DataStore resource", async () => {
  const { chosen } = open()
  await settle()
  fireEvent.input(document.querySelector(".agents-search input")!, { target: { value: "plan" } })
  click("[data-agent]")
  await settle()
  assert.equal(chosen[0]?.id, "a1")

  const stored = store.view(appAgentPermissionsResource, here, { installationId: "app-todo" })
  assert.equal(stored.state, "data", "picking an agent must publish updated permissions into DataStore for peer views")
  assert.deepEqual(stored.data.map(entry => [entry.agentId, entry.decision]), [["a1", "always"]])
})

test("row 2046: AgentPicker waits for a fresh ListAppAgentPermissions check instead of trusting stale DataStore cache", async () => {
  // Stale "always" in DataStore after an out-of-band revocation must not auto-return or skip saving.
  store.put(appAgentPermissionsResource, here, { installationId: "app-todo" }, [{ agentId: "a9", agentName: "Deployer", decision: "always", decidedAtMs: 1 }])
  const revoked = open({ id: "a9", machineId: away })
  await settle()
  assert.deepEqual(revoked.chosen, [], "must not auto-return a revoked agent from stale cache")
  assert.ok(document.querySelector("[data-agent-picker]"), "picker stays open for an explicit click")
  const refreshed = store.view(appAgentPermissionsResource, here, { installationId: "app-todo" })
  assert.equal(refreshed.state, "data")
  assert.deepEqual(refreshed.data, [], "fresh list clears stale cache")
  cleanup()

  // Stale empty DataStore after an out-of-band grant must still auto-return once the fresh list arrives.
  kept.set("a9", "always")
  const granted = open({ id: "a9", machineId: away })
  await settle()
  assert.deepEqual(granted.chosen.map(entry => entry?.id), ["a9"], "fresh list auto-returns an agent granted out-of-band")
  cleanup()

  // Non-permissions reply (e.g. refusal) must NOT trust stale cached "always" in DataStore.
  store.put(appAgentPermissionsResource, here, { installationId: "app-todo" }, [{ agentId: "a9", agentName: "Deployer", decision: "always", decidedAtMs: 1 }])
  const nonPermNav = { ...navigator, requestKernel: async () => ({ AppRequestFailed: { code: "unknown_request" } }) } as unknown as Navigator
  const chosenOnRefusal: (AppRecipient | null)[] = []
  render(<DataProvider store={store}><AgentPicker navigator={nonPermNav} kernelId={here} installationId="app-todo" appName="Todo" phone={false} known={{ id: "a9", machineId: away }} done={entry => chosenOnRefusal.push(entry)} /></DataProvider>)
  await settle()
  assert.deepEqual(chosenOnRefusal, [], "non-permissions reply must not auto-return stale cached always permission")
  assert.ok(document.querySelector("[data-agent-picker]"), "picker opens instead of trusting stale cache on refusal reply")
})

const published = (count: number) => ({
  ...navigator,
  rooms: still({
    [here]: { phase: { state: "ready" }, projects: [], rooms: [
      { ...room(here, "r1", "Launch"), workflows: [{ id: "w", name: "Run tests", working: false }] },
      room(here, "empty", "Empty"),
    ] },
  }),
  requestKernel: async (kernel: KernelId, request: Record<string, any>) => {
    if (!request.ListWorkflowPublications) return answers(kernel, request)
    assert.equal(kernel, here)
    assert.equal(request.ListWorkflowPublications.session_id, "r1")
    const publication = { id: "pub", workflow_id: "w", enabled: true, kind: "event_based", queue_ref: "in" }
    return { WorkflowPublicationsListed: { publications: [
      { ...publication, enabled: false }, { ...publication, kind: "schedule_only" },
      ...Array.from({ length: count }, (_, n) => ({ ...publication, id: "pub" + n, alias: "Check " + n })),
    ] } }
  },
}) as unknown as Navigator

async function recipients(count: number, anchor?: object) {
  const selected: unknown[] = []
  const call = createAppChromeBridge({
    onSetFooter: () => {}, onSetAgentPane: () => {},
    onPickAgent: async known => {
      render(<DataProvider store={store}><AgentPicker navigator={published(count)} kernelId={here} installationId="app-todo" appName="GitHub" phone={false} known={known} done={agent => selected.push(agent)} /></DataProvider>)
      return null
    },
  }).wrapCall(async () => { throw new Error("picker left the window") })
  await call("chariox.ui.pickAgent", { includeWorkflows: true, anchor })
  await settle()
  return selected
}

test("one notification list offers only local agents, assistants and enabled event workflows with their Room", async () => {
  const chosen = await recipients(1)
  const list = document.querySelector("[data-recipients]")!
  assert.ok(list)
  assert.deepEqual([...list.querySelectorAll("h3")].map(el => el.textContent), ["Agents", "Assistants", "Workflows"])
  assert.equal(list.querySelectorAll("[data-recipient]").length, 4)
  assert.match(list.textContent!, /Planner.*Launch.*Ada.*Run tests.*Launch/)
  assert.doesNotMatch(list.textContent!, /Deployer|Shelved|Their helper|Bob/)
  assert.equal(list.querySelector("input"), null)
  click('[data-recipient="workflow"]')
  assert.deepEqual(chosen, [{ kind: "workflow", sessionId: "r1", publicationRef: "pub0", queueRef: "in", name: "Run tests", roomName: "Launch" }])
  assert.deepEqual(sent, [])
})

test("recipient search starts at ten and narrows across groups", async () => {
  await recipients(6)
  assert.equal(document.querySelector("[data-recipients] input"), null)
  cleanup()
  const chosen = await recipients(7)
  fireEvent.input(document.querySelector("[data-recipients] input")!, { target: { value: "ada" } })
  assert.equal(document.querySelectorAll("[data-recipient]").length, 1)
  click('[data-recipient="assistant"]')
  await settle()
  assert.equal((chosen[0] as AppPickedAgent).id, "a-ada")
})

test("the notification list attaches to the field and grows towards the available space", async () => {
  await recipients(1, { left: 0.1, right: 0.6, top: 0.7, bottom: 0.8 })
  const menu = document.querySelector<HTMLElement>("[data-agent-picker]")!
  assert.equal(menu.dataset.anchor, "above")
  assert.equal(menu.style.getPropertyValue("--field-left"), "10%")
  cleanup()
  await recipients(1, { left: 0.2, right: 0.7, top: 0.1, bottom: 0.2 })
  assert.equal(document.querySelector<HTMLElement>("[data-agent-picker]")!.dataset.anchor, "below")
})

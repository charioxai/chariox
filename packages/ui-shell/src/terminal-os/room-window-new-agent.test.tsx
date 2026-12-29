// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The whole Room window while the machine makes an agent: it can list the new agent before it answers which one it made.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { createStore } from "@chariox/terminal-domain"
import { CarryProvider } from "./carry-state.js"
import { openQuestionCards } from "./passkey-card-on-screen.js"
import { PasskeyContext } from "./passkey-context.js"
import { RoomWindow } from "./room-window.js"

const agent = (id: string, name: string) => ({ id, name, provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] })
const none = createStore<readonly never[]>([]), nothing = createStore<Record<string, never>>({})
const room = (agents: readonly ReturnType<typeof agent>[]) => ({
  phase: "ready", title: "Room 1", viewerOwnsRoom: false, agents, transcripts: Object.fromEntries(agents.map(entry => [entry.id, { turns: [], blobErrors: {} }])),
  interactions: [], decisions: [], operationStatuses: [], trees: [], waits: [], sudoWindows: [], setup: [], work: [], roomNotices: [],
})

test("the agent the prompt addresses is always the pane that is active, also while a new agent is being made", async t => {
  const state = createStore(room([agent("a1", "First"), agent("a2", "Second")]))
  const spawns = createStore<readonly { room: { kernelId: string; sessionId: string }; seq: number; failed: boolean; agentId?: string }[]>([])
  const session = {
    kernelId: "k1", roomId: "r1", state, stops: createStore({ waits: [], wakes: [], prompts: [] }), refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { r1: state.get().agents } }), rooms: createStore({ byKernel: {} }), stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: spawns, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame; window.cancelAnimationFrame = () => {}
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.requestAnimationFrame = frames.ask; window.cancelAnimationFrame = frames.cancel })
  let addressed: string | null = null
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const tab = (promptAgentId?: string) => ({ id: "t-r1", kind: "room", title: "Room 1", kernel: "k1", roomId: "r1", ...(promptAgentId ? { promptAgentId } : {}) })
  const props = { navigator, focused: true, deskActive: true, prepared: { room: session }, onClose: () => {}, onRenamed: () => {}, storage: null, principal: "u1", rememberedPrincipal: "u1", views: { select: () => {} },
    onTarget: (agentId: string | null) => { addressed = agentId; show() } }
  const show = () => root.render(<CarryProvider state={null} change={undefined} navigator={navigator as never}><PasskeyContext.Provider value={hub as never}><RoomWindow {...(props as unknown as Parameters<typeof RoomWindow>[0])} tab={tab(addressed ?? undefined) as never} /></PasskeyContext.Provider></CarryProvider>)
  await act(async () => show())
  const rows = () => [...host.querySelectorAll<HTMLElement>("[data-room-agent]")]
  const panes = () => [...host.querySelectorAll<HTMLElement>("[data-strip-pane]")].map(pane => pane.dataset.stripPane)
  assert.deepEqual(rows().map(row => row.dataset.roomAgent).sort(), ["a1", "a2"])

  await act(async () => spawns.update(() => [{ room: { kernelId: "k1", sessionId: "r1" }, seq: 1, failed: false }]))
  await act(async () => state.update(() => room([agent("a1", "First"), agent("a2", "Second"), agent("new", "Third")])))
  assert.ok(!panes().includes("new"), "its pane waits behind the stand-in")
  assert.deepEqual(rows().map(row => row.dataset.roomAgent).sort(), ["a1", "a2", "pending-spawn:1"], "the list offers what has a pane")

  await act(async () => spawns.update(() => [{ room: { kernelId: "k1", sessionId: "r1" }, seq: 1, failed: false, agentId: "new" }]))
  assert.deepEqual(rows().map(row => row.dataset.roomAgent).sort(), ["a1", "a2", "new"])
  for (const id of ["a2", "new", "a1"]) {
    await act(async () => rows().find(row => row.dataset.roomAgent === id)!.click())
    assert.equal(host.querySelector<HTMLElement>(".pane-active")?.closest<HTMLElement>("[data-strip-pane]")?.dataset.stripPane, id)
  }
})

test("handing off selection from a pending spawn to the created agent never flashes back to the first agent", async t => {
  const state = createStore(room([agent("a1", "First")]))
  const spawns = createStore<readonly { room: { kernelId: string; sessionId: string }; seq: number; failed: boolean; agentId?: string }[]>([])
  const session = {
    kernelId: "k1", roomId: "r1", state, stops: createStore({ waits: [], wakes: [], prompts: [] }), refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { r1: state.get().agents } }), rooms: createStore({ byKernel: {} }), stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: spawns, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame; window.cancelAnimationFrame = () => {}
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.requestAnimationFrame = frames.ask; window.cancelAnimationFrame = frames.cancel })
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const views = { select: () => {} }
  function Harness() {
    const [addressed, setAddressed] = useState<string | null>("a1")
    const tab = { id: "t-r1", kind: "room" as const, title: "Room 1", kernel: "k1", roomId: "r1", promptAgentId: addressed }
    return (
      <CarryProvider state={null} change={undefined} navigator={navigator as never}>
        <PasskeyContext.Provider value={hub as never}>
          <RoomWindow
            {...({ navigator, focused: true, deskActive: true, prepared: { room: session }, onClose: () => {}, onRenamed: () => {}, storage: null, principal: "u1", rememberedPrincipal: "u1", views, onTarget: setAddressed, tab } as unknown as Parameters<typeof RoomWindow>[0])}
          />
        </PasskeyContext.Provider>
      </CarryProvider>
    )
  }
  await act(async () => root.render(<Harness />))
  const active: (string | null)[] = []
  const observer = new window.MutationObserver(() => {
    const id = host.querySelector<HTMLElement>(".room-agent-row.active")?.dataset.roomAgent ?? null
    if (active.at(-1) !== id) active.push(id)
  })
  observer.observe(host, { subtree: true, childList: true, attributes: true })
  // Pending spawn starts, then SpawnAgent sets agentId AND Room state lists spawned-1 and prunes pendingSpawns before React renders.
  await act(async () => spawns.update(() => [{ room: { kernelId: "k1", sessionId: "r1" }, seq: 1, failed: false }]))
  await act(async () => {
    spawns.update(() => [{ room: { kernelId: "k1", sessionId: "r1" }, seq: 1, failed: false, agentId: "spawned-1" }])
    state.update(() => room([agent("a1", "First"), agent("spawned-1", "Second")]))
    spawns.update(() => [])
  })
  observer.disconnect()
  const pending = active.findIndex(id => id?.startsWith("pending-spawn:") ?? false)
  assert.ok(pending >= 0, `pending row was selected (${active.join(" → ")})`)
  assert.deepEqual(active.slice(pending + 1), ["spawned-1"], `selection must hand off straight from pending-spawn to spawned-1 (${active.join(" → ")})`)
})

test("row 2917: off-screen agent panes in RoomWindow/PaneStrip never register openQuestionCards while hidden or after leaving view", async t => {
  const idle: Array<() => void> = []
  const restores: Array<() => void> = []
  const define = (target: object, name: string, descriptor: PropertyDescriptor) => {
    const before = Object.getOwnPropertyDescriptor(target, name)
    Object.defineProperty(target, name, { configurable: true, ...descriptor })
    restores.push(() => { if (before) Object.defineProperty(target, name, before); else Reflect.deleteProperty(target, name) })
  }
  define(window, "requestIdleCallback", { value: (run: () => void) => idle.push(run) })
  define(window, "cancelIdleCallback", { value: (id: number) => { idle[id - 1] = () => {} } })
  // Narrow single-column width (390 px) so only the selected agent pane is in view while other panes stay mounted with data-out-of-view.
  define(window.HTMLElement.prototype, "offsetWidth", { get: () => 390 })
  define(window.HTMLElement.prototype, "clientHeight", { get: () => 700 })
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}

  const questionB = {
    id: "q-b",
    agentId: "a2",
    shownInAgentId: "a2",
    kind: "choice" as const,
    title: "Proceed?",
    body: "Should agent B run the migration?",
    choices: [{ id: "yes", label: "Yes", style: "primary" as const, requiresPasskey: false, unlock: null }],
    createdAtMs: 1_000,
    updatedAtMs: 1_000,
  }
  const state = createStore({
    ...room([agent("a1", "First"), agent("a2", "Second")]),
    interactions: [questionB],
  })
  const spawns = createStore<readonly { room: { kernelId: string; sessionId: string }; seq: number; failed: boolean; agentId?: string }[]>([])
  const session = {
    kernelId: "k1", roomId: "r1", state, stops: createStore({ waits: [], wakes: [], prompts: [] }), refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "Studio", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { r1: state.get().agents } }), rooms: createStore({ byKernel: {} }), stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: spawns, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestAnimationFrame = frames.ask
    window.cancelAnimationFrame = frames.cancel
    for (const restore of restores.reverse()) restore()
    openQuestionCards.update(() => [])
  })
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const views = { select: () => {} }
  let selectAgent = (_id: string) => {}
  function Harness() {
    const [addressed, setAddressed] = useState<string | null>("a1")
    selectAgent = setAddressed
    const tab = { id: "t-r1", kind: "room" as const, title: "Room 1", kernel: "k1", roomId: "r1", promptAgentId: addressed }
    return (
      <CarryProvider state={null} change={undefined} navigator={navigator as never}>
        <PasskeyContext.Provider value={hub as never}>
          <RoomWindow
            {...({ navigator, focused: true, deskActive: true, prepared: { room: session }, onClose: () => {}, onRenamed: () => {}, storage: null, principal: "u1", rememberedPrincipal: "u1", views, onTarget: setAddressed, tab } as unknown as Parameters<typeof RoomWindow>[0])}
          />
        </PasskeyContext.Provider>
      </CarryProvider>
    )
  }

  await act(async () => root.render(<Harness />))
  // Idle ahead-draw mounts a2 while a1 is in view (a2 sits off-screen with data-out-of-view).
  await act(async () => { idle.splice(0).forEach(run => run()) })
  const paneB = () => host.querySelector<HTMLElement>('[data-strip-pane="a2"]')
  assert.equal(paneB()?.dataset.outOfView, "true", "agent a2 pane must be mounted off-screen")
  assert.ok(paneB()?.querySelector('[data-room-pane="a2"]'), "off-screen agent a2 must be drawn ahead by useDrawnPanes")
  assert.deepEqual(
    openQuestionCards.get().map(item => item.interactionId),
    [],
    "off-screen agent a2 must NOT register q-b as an open question card while hidden",
  )

  // Bringing a2 into view registers q-b so the duplicate top banner hides.
  await act(async () => { selectAgent("a2") })
  assert.equal(paneB()?.dataset.outOfView, undefined, "agent a2 pane is now visible")
  assert.deepEqual(
    openQuestionCards.get().map(item => item.interactionId),
    ["q-b"],
    "visible agent a2 must register q-b in openQuestionCards",
  )

  // Switching back to a1 leaves a2 mounted off-screen, and immediately removes q-b so its banner returns.
  await act(async () => { selectAgent("a1") })
  assert.equal(paneB()?.dataset.outOfView, "true", "agent a2 pane is off-screen again")
  assert.ok(paneB()?.querySelector('[data-room-pane="a2"]'), "visited agent a2 stays mounted while off-screen")
  assert.deepEqual(
    openQuestionCards.get().map(item => item.interactionId),
    [],
    "leaving agent a2 off-screen must remove q-b from openQuestionCards",
  )
})

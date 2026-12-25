// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The whole Room window while the machine makes an agent: it can list the new agent before it answers which one it made.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createStore } from "@chariox/terminal-domain"
import { CarryProvider } from "./carry-state.js"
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

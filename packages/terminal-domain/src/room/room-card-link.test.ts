// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { createStore } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import type { Navigator } from "../navigator/navigator.js"
import type { RoomsState } from "../navigator/rooms-store.js"
import type { RoomSession, RoomState } from "./room-session.js"
import { readRoomSnapshot } from "./room-state.js"
import { followLinkedRoomCard } from "./room-card-link.js"

// subagentcards (review c#673): a card link follows the card as its Room shows it, not a list of Rooms that ask for the person.
const kernel = "k1" as KernelId
const card = (id: string, message = "Acquire a machine at the connected service's quoted rate?") => ({ surface: "card", card_type: "provider_native_permission", id, kernel_operation_id: id, related_agent_id: "grandchild", shown_in_agent_id: "agent-1", message, choices: [{ id: "approve", label: "Approve" }, { id: "deny", label: "Deny" }] })

/** One Room that asks for the person, as the Room list shows it, and the Room itself as the kernel answers and as its session follows it. */
function harness(cards: readonly Record<string, unknown>[]) {
  let open = cards
  let reachable = true
  const response = () => recordedSessionStateReply({ session: { id: "room-1", agents: [{ id: "agent-1" }], active_interactions: open }, agent_activity: {} })
  const roomState = () => {
    const snapshot = readRoomSnapshot(response(), "room-1")
    return { refreshing: false, phase: reachable ? "ready" : "failed", title: "Room", setup: [], viewerOwnsRoom: false, collaborators: null, agents: snapshot.agents, interactions: snapshot.interactions, decisions: snapshot.decisions, sudoWindows: [], transcripts: {}, error: null } as RoomState
  }
  const sessionState = createStore<RoomState>(roomState())
  const rooms = createStore<RoomsState>({ [kernel]: { phase: { state: "ready" }, projects: [], rooms: [{ kernelId: kernel, id: "room-1", title: "Room", projectId: null, status: "needs-input", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] }] } } as unknown as RoomsState)
  const navigator = {
    rooms,
    requestKernel: async () => { if (!reachable) throw new Error("kernel connection is not ready"); return response() },
    openRoom: () => ({ kernelId: kernel, roomId: "room-1", state: sessionState, close: async () => {} }) as unknown as RoomSession,
  } as unknown as Navigator
  const shown: string[] = []
  const follow = (id: string) => (followLinkedRoomCard as (...args: unknown[]) => () => void)(navigator, kernel, id,
    (linked: { card: { id: string; message: string } } | "absent") => shown.push(linked === "absent" ? "absent" : `${linked.card.id}: ${linked.card.message}`), () => {})
  return {
    shown, follow,
    /** The kernel changes the Room's cards; the Room list still shows the Room asking for the person. */
    change: (next: readonly Record<string, unknown>[]) => { open = next; sessionState.update(roomState) },
    unreachable: () => { reachable = false; sessionState.update(roomState) },
    reconnect: () => { reachable = true; sessionState.update(roomState) },
  }
}
const settle = () => new Promise(resolve => setTimeout(resolve, 10))

test("a card answered elsewhere while its Room still asks for another card is no longer offered at its link", async () => {
  const h = harness([card("a"), card("b")])
  const stop = h.follow("a")
  await settle()
  assert.equal(h.shown.at(-1)?.startsWith("a: "), true, JSON.stringify(h.shown))
  h.change([card("b")])
  await settle()
  assert.equal(h.shown.at(-1), "absent", JSON.stringify(h.shown))
  stop()
})

test("a card the kernel asks again under the same id shows its new question at its link", async () => {
  const h = harness([card("a")])
  const stop = h.follow("a")
  await settle()
  h.change([card("a", "That passphrase did not unlock the Vault. Enter it again.")])
  await settle()
  assert.equal(h.shown.at(-1), "a: That passphrase did not unlock the Vault. Enter it again.", JSON.stringify(h.shown))
  stop()
})

test("a Room that could not be read at first shows the card once it is read after the connection returns", async () => {
  const h = harness([card("a")])
  h.unreachable()
  const stop = h.follow("a")
  await settle()
  assert.equal(h.shown.includes("absent"), false, "a Room not read yet never makes the link expire")
  h.reconnect()
  await settle()
  assert.equal(h.shown.at(-1)?.startsWith("a: "), true, JSON.stringify(h.shown))
  stop()
})

// Row 3113: a card an agent holds does not make its Room ask for the person, and its link still opens it.
test("a card an agent holds is found at its link although its Room does not ask for the person", async () => {
  const held = card("held")
  const session = { id: "room-1", agents: [{ id: "agent-1" }], active_interactions: [held] }
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ replaceSession: session, agent_activity: {} }), "room-1")
  const sessionState = createStore<RoomState>({ refreshing: false, phase: "ready", title: "Room", setup: [], viewerOwnsRoom: false, collaborators: null, agents: snapshot.agents, interactions: snapshot.interactions, decisions: snapshot.decisions, sudoWindows: [], transcripts: {}, error: null } as RoomState)
  const rooms = createStore<RoomsState>({ [kernel]: { phase: { state: "ready" }, projects: [], rooms: [{ kernelId: kernel, id: "room-1", title: "Room", projectId: null, status: "working", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] }] } } as unknown as RoomsState)
  const opened: string[] = []
  const navigator = {
    rooms,
    requestKernel: async (_kernel: KernelId, request: unknown) => {
      assert.deepEqual(request, { ListSessions: null })
      return { SessionsListed: { sessions: [{ id: "room-0", active_interactions: [] }, session] } }
    },
    openRoom: (_kernel: KernelId, roomId: string) => { opened.push(roomId); return { kernelId: kernel, roomId, state: sessionState, close: async () => {} } as unknown as RoomSession },
  } as unknown as Navigator
  const shown: string[] = []
  const stop = followLinkedRoomCard(navigator, kernel, "held", linked => shown.push(linked === "absent" ? "absent" : linked.card.id))
  await settle()
  assert.deepEqual(shown, ["held"])
  assert.deepEqual(opened, ["room-1"], "only the Room that holds the card is opened")
  stop()
})

// Row 3258: a failed ListSessions while the Room list is ready and every opened Room was read must not hold the link open;
// a card found later (in an asking Room or on a subsequent ListSessions retry) still replaces "absent".
test("row 3258: a refused ListSessions presents absent once the Room list is ready, and a card found later replaces absent", async () => {
  const held = card("held")
  const session = { id: "room-1", agents: [{ id: "agent-1" }], active_interactions: [held] }
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ replaceSession: session, agent_activity: {} }), "room-1")
  const sessionState = createStore<RoomState>({ refreshing: false, phase: "ready", title: "Room", setup: [], viewerOwnsRoom: false, collaborators: null, agents: snapshot.agents, interactions: snapshot.interactions, decisions: snapshot.decisions, sudoWindows: [], transcripts: {}, error: null } as RoomState)
  const rooms = createStore<RoomsState>({ [kernel]: { phase: { state: "ready" }, projects: [], rooms: [{ kernelId: kernel, id: "room-1", title: "Room", projectId: null, status: "working", agentCount: 1, agents: [], unreadAgentCount: 0, lastActiveMs: 1, workflows: [] }] } } as unknown as RoomsState)
  let refuse = true
  const navigator = {
    rooms,
    requestKernel: async (_kernel: KernelId, request: unknown) => {
      assert.deepEqual(request, { ListSessions: null })
      if (refuse) throw new Error("ListSessions failed")
      return { SessionsListed: { sessions: [session] } }
    },
    openRoom: () => ({ kernelId: kernel, roomId: "room-1", state: sessionState, close: async () => {} }) as unknown as RoomSession,
  } as unknown as Navigator
  const shown: string[] = []
  const stop = followLinkedRoomCard(navigator, kernel, "held", linked => shown.push(linked === "absent" ? "absent" : linked.card.id))
  await settle()
  assert.deepEqual(shown, ["absent"], "refused ListSessions with ready Room list presents absent immediately")
  refuse = false
  rooms.update(prev => ({ ...prev, [kernel]: { ...prev[kernel]!, rooms: [{ ...prev[kernel]!.rooms[0]!, lastActiveMs: 2 }] } }))
  await settle()
  assert.deepEqual(shown, ["absent", "held"], "a card found on a subsequent ListSessions retry replaces absent")
  stop()
})

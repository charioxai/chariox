// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room's presentation and unread state, as one table (#928 review of 2747ec92c3). A Room view tells the kernel an agent's output was
// seen (AcknowledgeAgentOutputSeen carries the agent only), so the rules are about what the view holds against what the kernel holds:
//
//   Safe   An acknowledgement goes out only while the view's history of that agent holds the newest output the kernel has for it.
//   Live   Once every read has settled and the Room is shown, presenting the shown output acknowledges it.
//   Fresh  When `opened()` resolves, the view holds the kernel's newest history (a Room just attached, parked, hidden or offline).
//
// Every cell: a Room state (shown; parked: its window closed within the grace time; hidden: on a Desk not shown; offline: its event
// carrier lost, the control link ready) x a read of the agent's history (none; in flight; held for the paced follow-up) x the kernel's
// unread mark (set; clear), then every ordered pair of events (output, open, park, show, transport_closed, read done): an edge case is a
// sequence (output while parked, then open). After each step the view presents what it shows, as the pane does, and the kernel model
// checks Safe; then everything settles and it checks Live. A held reply carries the history as the kernel held it when asked.
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import type { KernelEventRecord } from "../platform/kernel-link.js"
import { FakeLink, kernelId } from "../navigator/test-support.js"
import { startRoomSession } from "./room-session.js"

type RoomState = "shown" | "parked" | "hidden" | "offline"
type ReadState = "none" | "in flight" | "held"
type RoomEvent = "output" | "open" | "park" | "show" | "transport_closed" | "read done"
const roomStates: readonly RoomState[] = ["shown", "parked", "hidden", "offline"]
const readStates: readonly ReadState[] = ["none", "in flight", "held"]
const events: readonly RoomEvent[] = ["output", "open", "park", "show", "transport_closed", "read done"]

const turn = (id: string, at: number) => ({ turn_id: id, started_at_ms: at, lifecycle: "completed", user_prompt: { entry_index: at, entry: { kind: "user_prompt", text: `prompt ${id}` } }, summary: { entry_index: at + 1, entry: { kind: "provider_output", text: `answer ${id}` } } })
const settle = async () => { for (let i = 0; i < 30; i++) await Promise.resolve() }

/** The kernel: a1 (the agent the person reads) and a2 (another agent of the Room), their turns, a1's unread mark, held history reads. */
function kernelModel(unread: boolean) {
  const link = new FakeLink(kernelId("k1"))
  link.statusValue = { state: "ready", protocol: 1030 }
  const turns: Record<string, string[]> = { a1: ["t1"], a2: ["b1"] }
  let gate = false
  const waiting: (() => void)[] = []
  const outline = () => ({ SessionHistoryOutline: { agents: Object.entries(turns).map(([agent, ids]) => ({ agent_id: agent, turns: ids.map((id, index) => turn(id, (index + 1) * 10)), next_cursor: null })) } })
  const roomState = () => recordedSessionStateReply({ session: { id: "r1", agents: [{ id: "a1", alias: "Reader" }, { id: "a2", alias: "Other" }] }, agent_activity: { a1: { unread_idle_output: unread }, a2: { status: "working" } } })
  link.answer = request => "AttachSessionView" in request ? { SessionViewAttached: { attachment: { id: "attachment", session_id: "r1" }, state: roomState(), history: outline() } }
    : "GetSessionState" in request ? roomState()
    : "GetSessionHistoryOutline" in request ? (gate ? (answer => new Promise(resolve => { waiting.push(() => resolve(answer)) }))(outline()) : outline())
    : "ListKernelAccessGrants" in request ? link.accessReply : {}
  return {
    link, turns,
    hold() { gate = true },
    release() { gate = false; for (const go of waiting.splice(0)) go() },
    /** A finished turn of the agent: the kernel holds it, and the Room is told. */
    output(agent: string) { turns[agent]!.push(`${agent}-${turns[agent]!.length + 1}`); link.emit({ event: "assistant_message_completed", session_id: "r1", agent_id: agent } as unknown as KernelEventRecord) },
    newest: () => turns.a1!.at(-1)!,
  }
}

async function cell(roomState: RoomState, readState: ReadState, unread: boolean, sequence: readonly RoomEvent[]) {
  const kernel = kernelModel(unread)
  let clock = 0, acknowledgements = 0
  const scheduled: (() => void)[] = []
  const room = startRoomSession({ kernelId: kernel.link.kernelId, roomId: "r1", openKernelLink: () => kernel.link, now: () => clock, schedule: run => { scheduled.push(run); return () => {} }, acknowledge: async () => { acknowledgements++; return { acknowledged: true } } })
  await settle()
  assert.equal(room.state.get().phase, "ready")
  const shownTurns = () => room.state.get().transcripts.a1?.turns.map(entry => entry.turn_id) ?? []
  const present = () => { const revision = room.state.get().transcripts.a1?.revision; return revision ? room.presentOutput("a1", revision) : Promise.resolve({ acknowledged: false }) }
  const safe = async (step: string) => {
    const before = acknowledgements
    await present()
    await settle()
    if (acknowledgements > before) assert.ok(shownTurns().includes(kernel.newest()), `${step}: acknowledged while the view lacks ${kernel.newest()} (shows ${shownTurns().join(",")})`)
  }

  // The read state, entered while the Room is shown.
  if (readState === "in flight") { kernel.hold(); kernel.output("a1"); await settle() }
  if (readState === "held") {
    kernel.hold(); kernel.output("a2"); await settle()
    kernel.output("a1"); await settle()
    clock = 500; kernel.release(); await settle()
  }
  await safe("read state")
  // The Room state.
  if (roomState === "parked" || roomState === "hidden") room.showing(false)
  if (roomState === "offline") kernel.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as KernelEventRecord)
  await settle()
  await safe("Room state")

  // The events.
  for (const event of sequence) {
    if (event === "output") kernel.output("a1")
    if (event === "open") {
      let opened = false
      void room.opened().then(() => { opened = true })
      await settle()
      if (opened) assert.ok(shownTurns().includes(kernel.newest()) || room.state.get().phase !== "ready", `Fresh: opened on ${shownTurns().join(",")} while the kernel holds ${kernel.newest()}`)
    }
    if (event === "park") room.showing(false)
    if (event === "show") room.showing(true)
    if (event === "transport_closed") kernel.link.emit({ event: "transport_closed", session_id: "r1", recoverable: true } as KernelEventRecord)
    if (event === "read done") { kernel.release(); for (const run of scheduled.splice(0)) run() }
    await settle()
    await safe(event)
  }

  // Everything settles and the Room is shown: Live.
  kernel.release()
  for (let round = 0; round < 4; round++) { for (const run of scheduled.splice(0)) run(); kernel.release(); await settle() }
  room.showing(true)
  if (roomState === "offline" || sequence.includes("transport_closed")) kernel.link.emit({ event: "transport_resumed", session_id: "r1" } as KernelEventRecord)
  for (let round = 0; round < 4; round++) { for (const run of scheduled.splice(0)) run(); kernel.release(); await settle() }
  await safe("settled")
  if (unread) {
    assert.ok(shownTurns().includes(kernel.newest()), `Live: the shown Room holds ${kernel.newest()} (shows ${shownTurns().join(",")})`)
    assert.ok(acknowledgements > 0, "Live: the shown output is acknowledged once nothing is left to read")
  }
  await room.close()
}

for (const roomState of roomStates) for (const readState of readStates) for (const unread of [true, false]) for (const first of events) for (const second of events) {
  test(`Room presentation: ${roomState}, read ${readState}, unread ${unread ? "set" : "clear"}, then ${first}, ${second}`, () => cell(roomState, readState, unread, [first, second]))
}

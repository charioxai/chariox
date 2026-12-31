// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A link to one card, `/s/<kernel>/<interaction>`, names no Room: the card is found in the Rooms of that kernel that ask
// for the person, and then followed in the Room that holds it, as that Room shows it. The Room's own session follows every
// change of its cards (a retry under the same id, a card answered elsewhere) and reads again after the connection returns.
// A card an agent holds does not make its Room ask for the person: when no asking Room has it, the kernel is asked once
// which Room does.
import type { KernelId } from "../platform/kernel-link.js"
import type { Navigator } from "../navigator/navigator.js"
import { roomsOf } from "../navigator/rooms-store.js"
import type { RoomSession, RoomState } from "./room-session.js"
import { decisionAsRequest, type RoomInteraction } from "./room-state.js"

/** The card as its Room shows it now; `decision` is a kernel decision, answered by the kernel's own rules. */
export interface LinkedRoomCard { readonly room: RoomSession; readonly card: RoomInteraction; readonly decision: boolean }

/** The card in a Room's state: undefined while the Room has not been read, null when the Room does not hold it. */
function cardIn(state: RoomState, interactionId: string): Omit<LinkedRoomCard, "room"> | null | undefined {
  if (state.phase === "archived") return null
  if (state.phase !== "ready") return undefined
  for (let i = 0; i < state.interactions.length; i++) {
    const asked = state.interactions[i]!
    if (asked.id === interactionId) return { card: asked, decision: false }
  }
  for (let i = 0; i < state.decisions.length; i++) {
    const decision = state.decisions[i]!
    if (decision.id === interactionId) return { card: decisionAsRequest(decision, decision.shownInAgentId ?? decision.agentId ?? ""), decision: true }
  }
  return null
}

/** The Room whose open cards include `interactionId`, in the kernel's list of its Rooms. */
function roomHolding(reply: Record<string, unknown>, interactionId: string): string | null {
  const listed = reply.SessionsListed as { readonly sessions?: readonly { readonly id: string; readonly active_interactions?: readonly { readonly id?: string }[] }[] } | undefined
  if (!listed?.sessions) throw new Error("The machine did not return its Rooms.")
  for (const session of listed.sessions) {
    for (const asked of session.active_interactions ?? []) if (asked.id === interactionId) return session.id
  }
  return null
}

/**
 * Follows the card `interactionId` names: `show` gets it as its Room shows it, every time it changes, or "absent" once
 * every Room that asks for the person has been read and none holds it, nor does any other. A Room that could not be read
 * yet is waited for.
 */
export function followLinkedRoomCard(navigator: Navigator, kernelId: KernelId, interactionId: string, show: (linked: LinkedRoomCard | "absent") => void): () => void {
  const rooms = new Map<string, { readonly session: RoomSession; readonly stop: () => void }>()
  let holder: string | null = null
  let shown: LinkedRoomCard | "absent" | null = null
  let stopped = false
  let lookup: "unasked" | "asking" | "asked" = "unasked"
  let elsewhere: string | null = null
  const close = (roomId: string) => { const room = rooms.get(roomId); if (!room) return; rooms.delete(roomId); room.stop(); void room.session.close() }
  const present = (next: LinkedRoomCard | "absent") => {
    const same = next === "absent" ? shown === "absent" : shown !== null && shown !== "absent" && next.room === shown.room && next.card === shown.card
    if (same) return
    shown = next
    show(next)
  }
  const open = (roomId: string) => {
    if (rooms.has(roomId)) return
    const session = navigator.openRoom(kernelId, roomId)
    rooms.set(roomId, { session, stop: session.state.subscribe(update) })
  }
  const allRead = () => {
    for (const { session } of rooms.values()) if (cardIn(session.state.get(), interactionId) === undefined) return false
    return true
  }
  const lookUp = async () => {
    lookup = "asking"
    try {
      elsewhere = roomHolding(await navigator.requestKernel(kernelId, { ListSessions: null }), interactionId)
    } catch {
      lookup = "unasked" // asked again when the Room list next changes
      if (!stopped && shown === null && roomsOf(navigator.rooms.get(), kernelId).phase.state === "ready" && allRead()) present("absent")
      return
    }
    lookup = "asked"
    update()
  }
  const update = () => {
    if (stopped) return
    const listing = roomsOf(navigator.rooms.get(), kernelId)
    const asking = new Set<string>()
    if (listing.phase.state === "ready") {
      for (let i = 0; i < listing.rooms.length; i++) {
        const room = listing.rooms[i]!
        if (room.status !== "needs-input") continue
        asking.add(room.id)
        open(room.id)
      }
    }
    if (elsewhere) { asking.add(elsewhere); open(elsewhere) }
    if (holder) {
      const session = rooms.get(holder)!.session
      const found = cardIn(session.state.get(), interactionId)
      if (found === undefined) return
      if (found) { present({ room: session, ...found }); return }
      holder = null
    }
    for (const [roomId, { session }] of rooms) {
      const found = cardIn(session.state.get(), interactionId)
      if (!found) continue
      holder = roomId
      for (const other of rooms.keys()) if (other !== roomId) close(other)
      present({ room: session, ...found })
      return
    }
    for (const roomId of rooms.keys()) if (!asking.has(roomId)) close(roomId)
    if (listing.phase.state !== "ready" || !allRead()) return
    if ((shown === null || shown === "absent") && lookup === "unasked") {
      void lookUp()
      if (shown === null) return
    } else if (shown === null && lookup !== "asked") {
      return
    }
    present("absent")
  }
  const stopRooms = navigator.rooms.subscribe(update)
  update()
  return () => { stopped = true; stopRooms(); for (const roomId of rooms.keys()) close(roomId) }
}

/** Answers the card in its Room as any client of that Room does; whether it closed is what the Room shows next. */
export async function answerLinkedRoomCard(linked: LinkedRoomCard, choiceId: string, reply?: string, username?: string): Promise<void> {
  if (linked.decision) {
    await linked.room.respondToInteraction(linked.card.id, linked.card.customChoice?.id === choiceId ? { choiceId, reply: reply ?? "", ...(username ? { username } : {}) } : { choiceId })
    return
  }
  const result = await linked.room.answerInteraction(linked.card.id, choiceId, reply, undefined, username)
  if (!result.answered && !result.closed) throw new Error(result.reason)
}

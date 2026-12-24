// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useLayoutEffect, useRef, useState } from "react"
import { keepIdentity, type RoomSession } from "@chariox/terminal-domain"

export type RoomState = ReturnType<RoomSession["state"]["get"]>

const whole = (state: RoomState) => state

/**
 * A Room's state for its panes, or the part of it that `read` takes: a change outside that part draws nothing. One look at an agent
 * changes the state five or six times within a moment (the event, the read it asks for, the output shown). Drawing that gives way to a
 * finger or a moving pane, and the changes that arrive while it is under way are drawn together afterwards. It is never started over, so
 * a Room whose agents write all the time keeps up.
 */
export function useRoomState(session: Pick<RoomSession, "state">): RoomState
export function useRoomState<Part>(session: Pick<RoomSession, "state">, read: (state: RoomState) => Part): Part
export function useRoomState(session: Pick<RoomSession, "state">, read: (state: RoomState) => unknown = whole): unknown {
  const [shown, setShown] = useState(() => ({ session, read, part: read(session.state.get()) }))
  const drawing = useRef(false)
  // Another Room, or another part of it, is drawn at once: nothing of the one before it may stay on screen.
  const now = shown.session === session && shown.read === read ? shown : { session, read, part: read(session.state.get()) }
  if (now !== shown) setShown(now)
  const follow = useRef(() => {})
  useLayoutEffect(() => {
    drawing.current = false
    follow.current = () => {
      if (drawing.current) return
      const part = keepIdentity(now.part, read(session.state.get()))
      if (part === now.part) return
      drawing.current = true
      startTransition(() => setShown({ session, read, part }))
    }
  }, [session, read, now])
  // After each drawing, what has changed meanwhile.
  useEffect(() => { follow.current() }, [now])
  useEffect(() => session.state.subscribe(() => follow.current()), [session])
  return now.part
}

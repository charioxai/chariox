// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { startTransition, useEffect, useLayoutEffect, useRef, useState } from "react"
import type { RoomSession } from "@chariox/terminal-domain"

type RoomState = ReturnType<RoomSession["state"]["get"]>

/**
 * A Room's state for its panes. One look at an agent changes it five or six times within a moment (the event, the read it asks for, the
 * output shown), and each change draws the Room and every pane. That drawing gives way to a finger or a moving pane, and the changes that
 * arrive while it is under way are drawn together afterwards. It is never started over, so a Room whose agents write all the time keeps up.
 */
export function useRoomState(session: Pick<RoomSession, "state">): RoomState {
  const [shown, setShown] = useState(() => ({ session, state: session.state.get() }))
  const drawing = useRef(false)
  // Another Room is drawn at once: nothing of the one before it may stay on screen.
  const now = shown.session === session ? shown : { session, state: session.state.get() }
  if (now !== shown) setShown(now)
  const follow = useRef(() => {})
  useLayoutEffect(() => {
    drawing.current = false
    follow.current = () => {
      if (drawing.current || session.state.get() === now.state) return
      drawing.current = true
      startTransition(() => setShown({ session, state: session.state.get() }))
    }
  }, [session, now])
  // After each drawing, what has changed meanwhile.
  useEffect(() => { follow.current() }, [now])
  useEffect(() => session.state.subscribe(() => follow.current()), [session])
  return now.state
}

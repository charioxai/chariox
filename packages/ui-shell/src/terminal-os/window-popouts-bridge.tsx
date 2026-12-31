// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy host for window pop-out BroadcastChannel coordination: mounted only in pop-out tabs or once a window is popped out.
import { useLayoutEffect } from "react"
import { useWindowPopouts, type InitialPopoutHandle, type WindowPopoutContent } from "./use-window-popouts.js"
import type { ShellSession } from "./use-shell-state.js"

export type WindowPopoutsState = ReturnType<typeof useWindowPopouts>

export function WindowPopoutsBridge({
  session,
  href,
  content,
  initialPopups,
  onState,
}: {
  readonly session: ShellSession
  readonly href: string
  readonly content?: WindowPopoutContent
  readonly initialPopups?: readonly InitialPopoutHandle[]
  readonly onState: (state: WindowPopoutsState) => void
}) {
  const popouts = useWindowPopouts(session, href, content, initialPopups)
  useLayoutEffect(() => {
    onState(popouts)
  }, [onState, popouts.child, popouts.state, popouts.open, popouts.close, popouts.focus, popouts.showRoom, popouts.isPoppedOut, popouts.returnWindow, popouts.changeWindows])
  return null
}

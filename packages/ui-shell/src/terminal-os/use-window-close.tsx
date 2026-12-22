// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import { tabsForFrame, type ShellState } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import { Overlay } from "./overlay.js"

function findWindowFrame(state: ShellState | null, windowId: string) {
  if (!state) return undefined
  for (const desk of state.desks) {
    for (const candidate of desk.windows) {
      if (candidate.id === windowId) return candidate
    }
  }
  return undefined
}

/** Top-bar entries represent whole windows, including every tab tiled inside them. */
export function useWindowClose(state: ShellState | null, close: ((windowId: string) => void) | null) {
  const [pending, setPending] = useState<string | null>(null)
  const frame = pending ? findWindowFrame(state, pending) : undefined
  useEffect(() => { if (pending && !frame) setPending(null) }, [pending, frame])
  const cancel = useCallback(() => setPending(null), [])
  const latestRef = useRef({ state, close })
  latestRef.current = { state, close }
  const requestClose = useCallback((windowId: string) => {
    const { state: currentState, close: currentClose } = latestRef.current
    if (!currentClose) return
    const target = findWindowFrame(currentState, windowId)
    if (!target) return
    if (tabsForFrame(target).length > 1) setPending(windowId)
    else currentClose(windowId)
  }, [])
  const confirmation = frame && close ? (
    <Overlay label="Close window" className="app-popup window-close-popup" layer="app-popup-layer" onClose={cancel}>
      <div className="app-popup-body">
        <p>Are you sure you want to close {tabsForFrame(frame).length} tabs?</p>
        <div className="work-editor-actions">
          <ActionControl action="window.close"><button type="button" data-autofocus data-action="cancel-close-window" onClick={cancel}>Cancel</button></ActionControl>
          <ActionControl action="window.close"><button type="button" className="work-editor-save" data-action="confirm-close-window" onClick={() => { close(frame.id); cancel() }}>Close</button></ActionControl>
        </div>
      </div>
    </Overlay>
  ) : null
  return { requestClose, confirmation }
}

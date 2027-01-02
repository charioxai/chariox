// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmation popup when Stop ends waits as well as the running turn; loads on first ask (lazy-surfaces.tsx).
import { Checkbox } from "../design-system/Checkbox.js"
import { OpenArea } from "../design-system/OpenArea.js"
import { memo } from "react"
import type { RoomStopTarget } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { Overlay } from "./overlay.js"

/** The kernel's labels already name each thing ("sub-agent reviewer"), so the list is them as they are. */
export const stopConfirmationText = (agentName: string, ends: readonly RoomStopTarget[]): string =>
  `Stop ${agentName}? It is waiting on ${ends.map(end => end.label).join(", ")}. These will stop too.`

export const StopConfirmationDialog = memo(function StopConfirmationDialog({ name, ends, dontAsk, onDontAskChange, onCancel, onConfirm }: {
  readonly name: string
  readonly ends: readonly RoomStopTarget[]
  readonly dontAsk: boolean
  readonly onDontAskChange: (checked: boolean) => void
  readonly onCancel: () => void
  readonly onConfirm: () => void
}) {
  return (
    <Overlay label="Stop agent" className="app-popup window-close-popup" layer="app-popup-layer" onClose={onCancel}>
      <div className="app-popup-body" data-stop-confirmation data-prompt-owned="true">
        <p>{stopConfirmationText(name, ends)}</p>
        <label className="machines-launch-check"><Checkbox data-action="stop-without-asking" checked={dontAsk} onChange={event => onDontAskChange(event.target.checked)} /> Don't ask again</label>
        <div className="work-editor-actions">
          <ActionControl action="agent.wait_cancel"><OpenArea data-autofocus data-action="cancel-stop" onClick={onCancel}>Cancel</OpenArea></ActionControl>
          <ActionControl action="agent.wait_cancel"><OpenArea className="work-editor-save" data-action="confirm-stop" onClick={onConfirm}>Stop</OpenArea></ActionControl>
        </div>
      </div>
    </Overlay>
  )
})

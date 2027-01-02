// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmation popup when closing a window with more than one tab; loads on first close prompt (lazy-surfaces.tsx).
import { memo } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { ActionControl } from "./action-control.js"
import { Overlay } from "./overlay.js"

export const WindowCloseConfirmation = memo(function WindowCloseConfirmation({ tabCount, onCancel, onConfirm }: {
  readonly tabCount: number
  readonly onCancel: () => void
  readonly onConfirm: () => void
}) {
  return (
    <Overlay label="Close window" className="app-popup window-close-popup" layer="app-popup-layer" onClose={onCancel}>
      <div className="app-popup-body">
        <p>Are you sure you want to close {tabCount} tabs?</p>
        <div className="work-editor-actions">
          <ActionControl action="window.close"><OpenArea data-autofocus data-action="cancel-close-window" onClick={onCancel}>Cancel</OpenArea></ActionControl>
          <ActionControl action="window.close"><OpenArea className="work-editor-save" data-action="confirm-close-window" onClick={onConfirm}>Close</OpenArea></ActionControl>
        </div>
      </div>
    </Overlay>
  )
})

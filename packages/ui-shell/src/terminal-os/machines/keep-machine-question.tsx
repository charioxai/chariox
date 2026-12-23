// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// leaving a launch that created its machine asks first, so the machine never runs unnoticed.
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useState } from "react"
import { Overlay } from "../overlay.js"
import { useCompact } from "../use-compact.js"

/** `onDelete` settles once Cloud answered; until then neither choice can be made again. */
export const KeepMachineQuestion = memo(function KeepMachineQuestion({name, note, onDelete, onKeep, onClose}: {readonly name: string; readonly note?: string; readonly onDelete: () => Promise<void>; readonly onKeep: () => void; readonly onClose: () => void}) {
  const compact = useCompact()
  const [deleting, setDeleting] = useState(false)
  return <Overlay label="Confirm action" className="app-popup" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={() => { if (!deleting) onClose() }}>
    <div className="app-popup-body">
      <p>Keep the new machine {name}? {note}</p>
      <div className="dialog-actions"><ActionButton kind="secondary" data-autofocus disabled={deleting} onClick={onKeep}>Keep</ActionButton><ActionButton kind="danger" data-solid="true" data-action="confirm-action" disabled={deleting} aria-busy={deleting} onClick={() => { setDeleting(true); void onDelete() }}>Delete</ActionButton></div>
    </div>
  </Overlay>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { pendingKernelRemovalsResource, type Navigator, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { kernelUndoUntilText } from "../../ui/kernel-removal-copy.js"
import { useKeyedAction } from "../data/use-action.js"
import { useResource } from "../data/use-resource.js"

/** Row 500: kernels removed from the Machines window wait here for their Undo (the same 24 hours and the same list as Settings > Machines & kernels). */
export function RemovedKernels({navigator, notify}: {readonly navigator: Navigator; readonly notify: (message: string) => void}) {
  const {watchKernelRemovals, undoKernelRemoval} = navigator
  useEffect(() => watchKernelRemovals?.call(navigator), [navigator, watchKernelRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)
  const undo = useKeyedAction("kernel.undo-remove", (entry: PendingKernelRemoval) => entry.targetId, async entry => {
    try { await undoKernelRemoval!.call(navigator, entry) }
    catch (error) { notify(`Could not undo removal of ${entry.kernelName}. Try again.`); throw error }
  })
  if (!undoKernelRemoval || removed.state !== "data" || removed.data.length === 0) return null
  return <div className="machines-removed" data-removed-kernels role="status">
    {removed.data.map(entry => <div key={entry.targetId} className="machines-removed-row" data-removed-kernel={entry.targetId}>
      <span>Removed {entry.kernelName}<small> · {kernelUndoUntilText(entry.undoUntil)}</small></span>
      <button type="button" className="button-secondary" aria-label={`Undo Remove ${entry.kernelName}`} onClick={() => { void undo.run(entry) }}>Undo</button>
    </div>)}
  </div>
}

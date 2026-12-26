// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState, type RefObject } from "react"
import { createPortal } from "react-dom"
import { deleteUndoMs, pendingKernelRemovalsResource, type Navigator, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { useKeyedAction } from "../data/use-action.js"
import { useResource } from "../data/use-resource.js"
import { FloatingUndoToast } from "../shell-toasts.js"

/**
 * Row 2388: shows a brief floating Undo toast (the same FloatingUndoToast used for agent deletes) when a machine is
 * removed while Machines is open. Disappears after deleteUndoMs or when Machines closes, keeping the list height intact;
 * the 24-hour recovery list lives in Settings > Machines & kernels and remains reachable via `kernel.undo_remove`.
 */
export const RemovedKernels = memo(function RemovedKernels({
  navigator,
  notify,
  active = true,
  containerRef,
  undoWindowMs = deleteUndoMs,
}: {
  readonly navigator: Navigator
  readonly notify: (message: string) => void
  readonly active?: boolean
  readonly containerRef?: RefObject<HTMLElement | null>
  readonly undoWindowMs?: number
}) {
  const { watchKernelRemovals, undoKernelRemoval } = navigator
  const knownIds = useRef<Set<string> | null>(null)
  const [toastEntry, setToastEntry] = useState<PendingKernelRemoval | null>(null)
  const [held, setHeld] = useState(false)

  useEffect(() => watchKernelRemovals?.call(navigator), [navigator, watchKernelRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)

  useEffect(() => {
    if (removed.state !== "data") return
    const currentIds = new Set(removed.data.map(entry => entry.targetId))
    if (knownIds.current === null) {
      knownIds.current = currentIds
      return
    }
    const added = removed.data.filter(entry => !knownIds.current!.has(entry.targetId))
    knownIds.current = currentIds
    if (added.length > 0 && active) {
      setHeld(false)
      setToastEntry(added.at(-1)!)
    } else {
      setToastEntry(current => (current && !currentIds.has(current.targetId) ? null : current))
    }
  }, [removed, active])

  useEffect(() => {
    if (!active && toastEntry) {
      setHeld(false)
      setToastEntry(null)
    }
  }, [active, toastEntry])

  useEffect(() => {
    if (!toastEntry || held) return
    const timer = setTimeout(() => { setToastEntry(null) }, undoWindowMs)
    return () => clearTimeout(timer)
  }, [toastEntry, held, undoWindowMs])

  const undo = useKeyedAction("kernel.undo-remove", (entry: PendingKernelRemoval) => entry.targetId, async entry => {
    try { await undoKernelRemoval!.call(navigator, entry) }
    catch (error) { notify(`Could not undo removal of ${entry.kernelName}. Try again.`); throw error }
  })

  if (!undoKernelRemoval || !active || !toastEntry) return null
  const host = containerRef?.current?.closest<HTMLElement>(".terminal-os")
    ?? containerRef?.current?.ownerDocument.body
    ?? (typeof document !== "undefined" ? (document.querySelector<HTMLElement>(".terminal-os") ?? document.body) : null)
  if (!host) return null

  return createPortal(
    <FloatingUndoToast
      host={host}
      toastKey={`${toastEntry.targetId}:${toastEntry.removedAt}`}
      undoId={toastEntry.targetId}
      message={`Removed ${toastEntry.kernelName}`}
      action="kernel.undo_remove"
      buttonAction="undo-remove-kernel"
      buttonAriaLabel={`Undo Remove ${toastEntry.kernelName}`}
      onPointerEnter={() => setHeld(true)}
      onPointerLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={event => {
        if (!event.currentTarget.contains(event.relatedTarget)) setHeld(false)
      }}
      onUndo={() => {
        const entry = toastEntry
        setHeld(false)
        setToastEntry(null)
        void undo.run(entry)
      }}
    />,
    host,
  )
})

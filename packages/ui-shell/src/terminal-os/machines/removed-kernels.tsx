// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState, type RefObject } from "react"
import { createPortal } from "react-dom"
import { deleteUndoMs, pendingKernelRemovalsResource, type Navigator, type PendingKernelRemoval } from "@chariox/terminal-domain"
import { useKeyedAction } from "../data/use-action.js"
import { useResource } from "../data/use-resource.js"
import { FloatingUndoToast } from "../floating-undo-toast.js"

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
  const { watchKernelRemovals, listPendingKernelRemovals, undoKernelRemoval } = navigator
  const knownIds = useRef<Set<string> | null>(null)
  const awaitingBaseline = useRef(Boolean(listPendingKernelRemovals))
  const [toastEntry, setToastEntry] = useState<PendingKernelRemoval | null>(null)
  const [held, setHeld] = useState(false)
  const activeRef = useRef(active)
  activeRef.current = active

  useEffect(() => (active ? watchKernelRemovals?.call(navigator) : undefined), [active, navigator, watchKernelRemovals])
  const removed = useResource(pendingKernelRemovalsResource, null, undefined)

  // Seed knownIds from a fresh read each time Machines becomes active so stale DataStore entries from an earlier open
  // never trigger a false toast when the server's 24-hour removal list arrives.
  useEffect(() => {
    if (!active) {
      knownIds.current = null
      awaitingBaseline.current = Boolean(listPendingKernelRemovals)
      setHeld(false)
      setToastEntry(null)
      return
    }
    if (!listPendingKernelRemovals) {
      awaitingBaseline.current = false
      return
    }
    let cancelled = false
    knownIds.current = null
    awaitingBaseline.current = true
    void listPendingKernelRemovals.call(navigator).then(
      entries => {
        if (cancelled) return
        knownIds.current = new Set(entries.map(entry => entry.targetId))
        awaitingBaseline.current = false
      },
      () => {
        if (cancelled) return
        awaitingBaseline.current = false
      },
    )
    return () => { cancelled = true }
  }, [active, navigator, listPendingKernelRemovals])

  useEffect(() => {
    if (!active || awaitingBaseline.current || removed.state !== "data") return
    const currentIds = new Set(removed.data.map(entry => entry.targetId))
    if (knownIds.current === null) {
      knownIds.current = currentIds
      return
    }
    const added = removed.data.filter(entry => !knownIds.current!.has(entry.targetId))
    knownIds.current = currentIds
    if (added.length > 0) {
      setHeld(false)
      setToastEntry(added.at(-1)!)
    } else {
      setToastEntry(current => (current && !currentIds.has(current.targetId) ? null : current))
    }
  }, [removed, active])

  useEffect(() => {
    if (!toastEntry || held) return
    const timer = setTimeout(() => { setToastEntry(null) }, undoWindowMs)
    return () => clearTimeout(timer)
  }, [toastEntry, held, undoWindowMs])

  const undo = useKeyedAction("kernel.undo-remove", (entry: PendingKernelRemoval) => entry.targetId, async entry => {
    try { await undoKernelRemoval!.call(navigator, entry) }
    catch (error) {
      if (activeRef.current) setToastEntry(current => current ?? entry)
      notify(`Could not undo removal of ${entry.kernelName}. Try again.`)
      throw error
    }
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

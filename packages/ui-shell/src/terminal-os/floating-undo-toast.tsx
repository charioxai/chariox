// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useState, type FocusEventHandler } from "react"
import { OpenArea } from "../design-system/OpenArea.js"
import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"

function floatingUndoBottom(doc: Document): string | undefined {
  const view = doc.defaultView
  if (!view) return undefined
  let highestTop = view.innerHeight
  for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) {
    if (el.dataset.desktopHidden === "true" || el.dataset.desktopHiddenPending === "true") continue
    const box = el.getBoundingClientRect()
    if (box.height > 0 && box.width > 0 && box.top < highestTop && box.top > view.innerHeight * 0.4) {
      highestTop = box.top
    }
  }
  const clearance = Math.max(0, Math.ceil(view.innerHeight - highestTop))
  return clearance > 0 ? `calc(${clearance}px + var(--density-gap))` : undefined
}

export interface FloatingUndoToastProps {
  readonly host: HTMLElement
  readonly toastKey: string
  readonly undoId: string
  readonly message: string
  readonly action: ShellUiActionName
  readonly buttonAction: string
  readonly buttonAriaLabel?: string
  readonly onUndo: () => void
  readonly onPointerEnter?: () => void
  readonly onPointerLeave?: () => void
  readonly onFocus?: FocusEventHandler<HTMLDivElement>
  readonly onBlur?: FocusEventHandler<HTMLDivElement>
}

/** Shared floating Undo toast overlay used across delete/remove actions so Undo never shifts or shrinks a list. */
export const FloatingUndoToast = memo(function FloatingUndoToast({
  host,
  toastKey,
  undoId,
  message,
  action,
  buttonAction,
  buttonAriaLabel,
  onUndo,
  onPointerEnter,
  onPointerLeave,
  onFocus,
  onBlur,
}: FloatingUndoToastProps) {
  const [undoBottom, setUndoBottom] = useState<string | undefined>(undefined)
  useLayoutEffect(() => {
    const doc = host.ownerDocument
    const update = () => setUndoBottom(floatingUndoBottom(doc))
    update()
    const view = doc.defaultView
    if (!view) return
    const ResizeObs = view.ResizeObserver
    const observer = ResizeObs ? new ResizeObs(update) : null
    if (observer) {
      for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) observer.observe(el)
    }
    view.addEventListener("resize", update)
    return () => {
      observer?.disconnect()
      view.removeEventListener("resize", update)
    }
  }, [host, toastKey])

  return (
    <div
      className="ds-toast-region"
      style={undoBottom ? { bottom: undoBottom } : undefined}
      onKeyDown={event => event.stopPropagation()}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave}
      onFocus={onFocus}
      onBlur={onBlur}
    >
      <div key={toastKey} className="ds-toast" role="status" data-undo-delete={undoId}>
        <span className="ds-toast-message">{message}</span>
        <ActionControl action={action}>
          <OpenArea
            className="window-tab-action"
            data-action={buttonAction}
            aria-label={buttonAriaLabel}
            onClick={onUndo}
          >
            Undo
          </OpenArea>
        </ActionControl>
      </div>
    </div>
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useState, type FocusEventHandler } from "react"
import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"

function floatingUndoBottom(doc: Document): string | undefined {
  const view = doc.defaultView
  if (!view) return undefined
  let highestTop = view.innerHeight
  for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) {
    if (el.dataset.desktopHidden === "true" || el.dataset.desktopHiddenPending === "true") continue
    const box = el.getBoundingClientRect()
    if (box.height <= 0 || box.width <= 0) continue
    if (el.dataset.phoneTyping === "true") {
      const promptHeight = Math.ceil(box.height)
      if (el.dataset.inappKeyboard === "true") {
        return `calc(var(--px) * 284 + env(safe-area-inset-bottom) + var(--density-radius) + ${promptHeight}px + var(--density-gap))`
      }
      const inset = el.style.getPropertyValue("--phone-keyboard-inset").trim()
      if (inset) {
        return `calc(max(env(safe-area-inset-bottom), ${inset}) + var(--density-radius) + ${promptHeight}px + var(--density-gap))`
      }
    }
    if (box.top < highestTop && box.top > view.innerHeight * 0.4) {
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
    const MutationObs = view.MutationObserver
    const mutations = MutationObs ? new MutationObs(update) : null
    const onTransitionEnd = (event: TransitionEvent) => {
      if (event.propertyName === "transform") update()
    }
    const bars = [...doc.querySelectorAll<HTMLElement>(".prompt-bar")]
    if (observer) {
      for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) observer.observe(el)
    }
    for (const bar of bars) {
      mutations?.observe(bar, {
        attributes: true,
        attributeFilter: ["data-phone-typing", "data-inapp-keyboard", "data-desktop-hidden", "data-phone-folded", "style"],
      })
      bar.addEventListener("transitionend", onTransitionEnd)
    }
    view.addEventListener("resize", update)
    view.visualViewport?.addEventListener("resize", update)
    return () => {
      observer?.disconnect()
      mutations?.disconnect()
      for (const bar of bars) bar.removeEventListener("transitionend", onTransitionEnd)
      view.removeEventListener("resize", update)
      view.visualViewport?.removeEventListener("resize", update)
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
          <button
            type="button"
            className="window-tab-action"
            data-action={buttonAction}
            aria-label={buttonAriaLabel}
            onClick={onUndo}
          >
            Undo
          </button>
        </ActionControl>
      </div>
    </div>
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type ReactElement, type ReactNode } from "react"
import { createPortal } from "react-dom"

export type InfoPopoverSide = "top" | "bottom"

export type InfoPopoverProps = {
  /** Accessible name for the info button (e.g. "About Standard mode"). */
  readonly label: string
  /** Interactive explanation shown when hovered, focused, or tapped. */
  readonly children: ReactNode
  readonly side?: InfoPopoverSide
  readonly className?: string
}

const CLOSE_DELAY_MS = 160
const VIEWPORT_MARGIN_PX = 12
const POPOVER_GAP_PX = 6

/**
 * Small info sign with an interactive popover that can hold links.
 * Stays open while the pointer moves from the sign into the popover, supports keyboard focus + Tab into links + Escape,
 * and opens on tap with a 44px touch target on narrow screens (closing on outside tap or Escape).
 */
export const InfoPopover = memo(function InfoPopover({
  label,
  children,
  side = "bottom",
  className,
}: InfoPopoverProps): ReactElement {
  const [open, setOpen] = useState(false)
  const [position, setPosition] = useState<CSSProperties | undefined>(undefined)
  const hostRef = useRef<HTMLSpanElement>(null)
  const triggerRef = useRef<HTMLButtonElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const openAtPointerDownRef = useRef(false)
  const suppressFocusOpenRef = useRef(false)
  const panelId = useId()

  const cancelClose = useCallback(() => {
    if (closeTimerRef.current !== null) {
      clearTimeout(closeTimerRef.current)
      closeTimerRef.current = null
    }
  }, [])

  const scheduleClose = useCallback(() => {
    cancelClose()
    closeTimerRef.current = setTimeout(() => {
      closeTimerRef.current = null
      setOpen(false)
    }, CLOSE_DELAY_MS)
  }, [cancelClose])

  useEffect(() => cancelClose, [cancelClose])

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current
    const panel = panelRef.current
    if (!trigger || !panel) return
    const rect = trigger.getBoundingClientRect()
    const panelRect = panel.getBoundingClientRect()
    const vw = window.innerWidth
    const vh = window.innerHeight
    const width = panelRect.width || Math.min(280, vw - VIEWPORT_MARGIN_PX * 2)
    const height = panelRect.height || 80
    const preferredLeft = rect.left + rect.width / 2 - width / 2
    const left = Math.max(VIEWPORT_MARGIN_PX, Math.min(preferredLeft, vw - width - VIEWPORT_MARGIN_PX))
    const fitsBelow = rect.bottom + POPOVER_GAP_PX + height + VIEWPORT_MARGIN_PX <= vh
    const fitsAbove = rect.top - POPOVER_GAP_PX - height - VIEWPORT_MARGIN_PX >= 0
    const placeTop = side === "top" ? (fitsAbove || !fitsBelow) : (!fitsBelow && fitsAbove)
    const top = placeTop
      ? Math.max(VIEWPORT_MARGIN_PX, rect.top - POPOVER_GAP_PX - height)
      : Math.min(vh - height - VIEWPORT_MARGIN_PX, rect.bottom + POPOVER_GAP_PX)
    setPosition({ left: `${Math.round(left)}px`, top: `${Math.round(top)}px` })
  }, [side])

  useLayoutEffect(() => {
    if (!open) {
      setPosition(undefined)
      return
    }
    updatePosition()
    window.addEventListener("resize", updatePosition)
    window.addEventListener("scroll", updatePosition, true)
    return () => {
      window.removeEventListener("resize", updatePosition)
      window.removeEventListener("scroll", updatePosition, true)
    }
  }, [open, updatePosition])

  const containsNode = useCallback((node: EventTarget | null) => {
    if (!node) return false
    const target = node as Node
    return Boolean(hostRef.current?.contains(target) || panelRef.current?.contains(target))
  }, [])

  useEffect(() => {
    if (!open) return
    const onPointerDown = (event: PointerEvent) => {
      if (!containsNode(event.target)) {
        cancelClose()
        setOpen(false)
      }
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation()
        cancelClose()
        if (document.activeElement !== triggerRef.current) {
          suppressFocusOpenRef.current = true
          triggerRef.current?.focus()
        }
        setOpen(false)
      }
    }
    document.addEventListener("pointerdown", onPointerDown, true)
    document.addEventListener("keydown", onKeyDown, true)
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("keydown", onKeyDown, true)
    }
  }, [open, cancelClose, containsNode])

  const portalHost = open
    ? (triggerRef.current?.closest<HTMLElement>(".terminal-os, .shell") ?? triggerRef.current?.ownerDocument.body ?? null)
    : null

  return (
    <span
      ref={hostRef}
      className={className ? `ds-info-popover-host ${className}` : "ds-info-popover-host"}
      onPointerEnter={event => {
        if (event.pointerType === "touch") return
        cancelClose()
        setOpen(true)
      }}
      onPointerLeave={event => {
        if (event.pointerType === "touch") return
        if (containsNode(document.activeElement)) return
        scheduleClose()
      }}
      onFocus={() => {
        if (suppressFocusOpenRef.current) {
          suppressFocusOpenRef.current = false
          return
        }
        cancelClose()
        setOpen(true)
      }}
      onBlur={event => {
        if (containsNode(event.relatedTarget)) return
        cancelClose()
        setOpen(false)
      }}
    >
      <button
        ref={triggerRef}
        type="button"
        className="ds-info-trigger"
        aria-label={label}
        aria-expanded={open}
        aria-controls={open ? panelId : undefined}
        onPointerDown={() => {
          openAtPointerDownRef.current = open
        }}
        onKeyDown={event => {
          if (open && event.key === "Tab" && !event.shiftKey) {
            const firstFocusable = panelRef.current?.querySelector<HTMLElement>('a[href], button:not(:disabled), [tabindex]:not([tabindex="-1"])')
            if (firstFocusable) {
              event.preventDefault()
              firstFocusable.focus()
            }
          }
        }}
        onClick={event => {
          event.stopPropagation()
          cancelClose()
          setOpen(current => (event.detail > 0 ? !openAtPointerDownRef.current : !current))
        }}
      >
        <svg className="ds-info-icon" viewBox="0 0 16 16" width="14" height="14" fill="none" aria-hidden="true">
          <circle cx="8" cy="8" r="6.25" stroke="currentColor" strokeWidth="1.25" />
          <path d="M8 7.25v4" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" />
          <circle cx="8" cy="4.75" r="0.85" fill="currentColor" />
        </svg>
      </button>
      {open && portalHost ? createPortal(
        <div
          ref={panelRef}
          id={panelId}
          role="dialog"
          aria-label={label}
          className="ds-info-popover"
          data-info-popover
          style={position}
          onPointerEnter={event => {
            if (event.pointerType === "touch") return
            cancelClose()
          }}
          onPointerLeave={event => {
            if (event.pointerType === "touch") return
            if (containsNode(document.activeElement)) return
            scheduleClose()
          }}
          onBlur={event => {
            if (containsNode(event.relatedTarget)) return
            cancelClose()
            setOpen(false)
          }}
          onKeyDown={event => {
            if (event.key !== "Tab") return
            const focusables = panelRef.current?.querySelectorAll<HTMLElement>('a[href], button:not(:disabled), [tabindex]:not([tabindex="-1"])')
            if (!focusables || focusables.length === 0) return
            if (event.shiftKey && event.target === focusables[0]) {
              event.preventDefault()
              if (document.activeElement !== triggerRef.current) {
                suppressFocusOpenRef.current = true
                triggerRef.current?.focus()
              }
            } else if (!event.shiftKey && event.target === focusables[focusables.length - 1]) {
              cancelClose()
              setOpen(false)
              if (document.activeElement !== triggerRef.current) {
                suppressFocusOpenRef.current = true
                triggerRef.current?.focus()
              }
            }
          }}
        >
          {children}
        </div>,
        portalHost,
      ) : null}
    </span>
  )
})

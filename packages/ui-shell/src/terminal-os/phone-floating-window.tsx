// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useLayoutEffect, useRef, useState, type PointerEvent, type ReactNode } from "react"
import { clientStorageChoiceKey, type ClientStorage } from "@chariox/terminal-domain"
import { useTouchTapOnEnd } from "./dismiss-gesture.js"
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { phoneFloatingStyles } from "./phone-floating-styles.js"
import { followPromptBar } from "./phone-prompt-space.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { WindowErrorBoundary, WindowSlot, WindowTeardownGuard, useWindowEventGuard } from "./window-error-boundary.js"

warmHeadStyle("phone-floating", phoneFloatingStyles)

/** Where the window is: the mini window, the whole screen, or collapsed to a tab on one edge. */
export type FloatingMode = "mini" | "full" | FloatingEdge
export type FloatingEdge = "left" | "right" | "top" | "bottom"
/** Where the mini window sits: above the prompt bar, or under the top bar. */
export type FloatingDock = "top" | "bottom"

/** A drag this long always moves the window; a shorter one moves it only as a flick. */
const DRAG_PX = 36
const FLICK_PX = 12
const FLICK_PX_PER_MS = 0.5
const TAP_PX = 8

export interface FloatingControls {
  readonly mode: FloatingMode
  readonly tab: boolean
  readonly full: boolean
  readonly dock: FloatingDock
  readonly setMode: (mode: FloatingMode) => void
  readonly setDock: (dock: FloatingDock) => void
}

interface Props {
  /** Which window this is on this device: its dock is remembered under this name, in this client's storage. */
  readonly name: string
  readonly storage: ClientStorage
  readonly className: string
  readonly label: string
  readonly openSequence: number
  /** Incrementing this moves a mini or full-screen floating window to the side edge (Row 1372). */
  readonly parkSequence?: number
  readonly onClose: () => void
  readonly labels: { readonly close: string; readonly maximize: string; readonly shrink: string; readonly show: string }
  /** The header's middle control (a title or a switcher); in a tab, the status it shows. */
  readonly title: (controls: FloatingControls) => ReactNode
  /** Beside the window, with the same controls: a menu its title opens. */
  readonly aside?: (controls: FloatingControls) => ReactNode
  /** A back gesture or Escape asks this first; true when it handled it (a menu closed). */
  readonly dismissInner?: () => boolean
  /** Something inside is open (a menu): Back closes it, even from a tab. */
  readonly innerOpen?: boolean
  /** The content's class, and its identity: new content (another assistant) mounts afresh. */
  readonly contentClassName: string
  readonly contentKey: string
  /** Keep the content mounted, but tell it when it is hidden in a tab. */
  readonly children: (visible: boolean) => ReactNode
}

const dockKey = (name: string) => clientStorageChoiceKey<FloatingDock>("chariox.phone-floating." + name, ["top", "bottom"])

const Back = memo(function Back({ dismiss }: { dismiss: () => void }) {
  usePhoneScreenBack(dismiss)
  return null
})

/** One floating phone window over everything: mini, full screen, or a tab on any edge (rows 1136, voice pill). */
const PhoneFloatingWindow = memo(function PhoneFloatingWindow({ name, storage, className, label, openSequence, parkSequence = 0, onClose, labels, title, aside, dismissInner, innerOpen = false, contentClassName, contentKey, children }: Props) {
  const [dock, setDockState] = useState<FloatingDock>(() => storage.read(dockKey(name)) ?? "bottom")
  const [mode, setMode] = useState<FloatingMode>("mini")
  const tab = mode !== "mini" && mode !== "full"
  const full = mode === "full"
  const windowKindName = name === "assistant" ? "Assistant" : "This window"
  const panel = useRef<HTMLElement>(null)
  useWindowEventGuard(panel)
  const drag = useRef<{ id: number; x: number; y: number; t: number } | null>(null)
  const moved = useRef(false)
  const reveal = useRef(openSequence)
  const parked = useRef(parkSequence)
  const setDock = (next: FloatingDock) => {
    setDockState(next)
    // Where storage cannot be written (a private mode), the dock holds for this page only.
    storage.write(dockKey(name), next)
  }
  useLayoutEffect(() => {
    if (reveal.current === openSequence) return
    reveal.current = openSequence
    setMode(current => current === "full" ? current : "mini")
  }, [openSequence])
  useLayoutEffect(() => {
    if (parked.current === parkSequence) return
    parked.current = parkSequence
    dismissInner?.()
    setMode(current => current === "mini" || current === "full" ? "right" : current)
  }, [parkSequence])

  // Activate tapped header buttons at the gesture's last event (cancelable touchend
  // or native click), never inside pointerup where unmounting leaks click behind the panel.
  const handle = useRef<HTMLElement>(null)
  useTouchTapOnEnd(handle, true, () => moved.current, TAP_PX)

  const restore = () => setMode("mini")
  const dismiss = () => {
    if (dismissInner?.()) return
    if (full) restore()
    else onClose()
  }
  const controls: FloatingControls = { mode, tab, full, dock, setMode, setDock }

  function endDrag(event: PointerEvent<HTMLElement>, cancel = false) {
    const start = drag.current
    if (!start || start.id !== event.pointerId) return
    drag.current = null
    const element = panel.current
    if (!element) return
    element.style.removeProperty("translate")
    delete element.dataset.dragging
    if (cancel) { moved.current = true; return }
    const dx = event.clientX - start.x, dy = event.clientY - start.y
    const distance = Math.max(Math.abs(dx), Math.abs(dy))
    const flick = distance >= FLICK_PX && distance / Math.max(1, event.timeStamp - start.t) >= FLICK_PX_PER_MS
    if (distance < DRAG_PX && !flick) return
    dismissInner?.()
    moved.current = true
    if (Math.abs(dx) > Math.abs(dy)) {
      if (!tab) setMode(dx < 0 ? "left" : "right")
      else if ((mode === "left" && dx > 0) || (mode === "right" && dx < 0)) restore()
    } else if (tab) {
      if ((mode === "top" && dy > 0) || (mode === "bottom" && dy < 0)) restore()
    } else if (full) {
      if (dy > 0) restore()
    } else if (dock === "bottom") {
      // Toward the top bar it moves there; on past the bottom it collapses to a tab there.
      if (dy < 0) setDock("top")
      else setMode("bottom")
    } else if (dy > 0) setDock("bottom")
    else setMode("top")
  }

  useLayoutEffect(() => {
    ensureHeadStyle(panel.current?.ownerDocument, "phone-floating", phoneFloatingStyles)
  }, [])
  useLayoutEffect(() => followPromptBar(panel.current), [])
  useLayoutEffect(() => {
    const shell = panel.current?.closest<HTMLElement>(".shell")
    if (!shell || mode !== "full") return
    shell.dataset.phoneFloatingFull = "true"
    return () => { delete shell.dataset.phoneFloatingFull }
  }, [mode])

  return <>
    {(!tab || innerOpen) && <Back dismiss={dismiss} />}
    <section className={"phone-floating " + className} ref={panel} data-dock={dock} data-mode={mode} aria-label={label}
      onKeyDown={event => {
        if (event.key !== "Escape" || event.defaultPrevented) return
        event.preventDefault()
        event.stopPropagation()
        dismiss()
      }}>
      <header ref={handle} data-floating-handle="" data-floating-tab={tab ? "" : undefined}
        onPointerDown={event => {
          if (!event.isPrimary || event.button !== 0 || drag.current) return
          const doc = event.currentTarget.ownerDocument
          const focused = doc.activeElement
          const HtmlEl = doc.defaultView?.HTMLElement
          if (event.pointerType === "touch" && HtmlEl && focused instanceof HtmlEl && event.currentTarget.contains(focused)) focused.blur()
          moved.current = false
          drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, t: event.timeStamp }
          const target = (event.target as Element).closest("button") ?? event.currentTarget
          target.setPointerCapture?.(event.pointerId)
        }}
        onPointerMove={event => {
          const start = drag.current
          if (!start || start.id !== event.pointerId) return
          const dx = event.clientX - start.x, dy = event.clientY - start.y
          if (!moved.current && Math.hypot(dx, dy) < TAP_PX) return
          moved.current = true
          const element = panel.current!
          element.dataset.dragging = ""
          element.style.translate = dx + "px " + (full ? Math.max(0, dy) : dy) + "px"
        }}
        onPointerUp={event => endDrag(event)}
        onPointerCancel={event => endDrag(event, true)}
        onLostPointerCapture={event => endDrag(event, true)}
        onClickCapture={event => {
          if (!moved.current || !event.detail) return
          event.stopPropagation()
          event.preventDefault()
        }}>
        {tab ? <>
          {title(controls)}
          <ToolbarButton label={labels.show} onClick={restore}><Icon name="chevron" /></ToolbarButton>
        </> : <>
          <ToolbarButton label={labels.close} onClick={onClose}><Icon name="close" /></ToolbarButton>
          {title(controls)}
          <ToolbarButton label={full ? labels.shrink : labels.maximize} onClick={() => setMode(full ? "mini" : "full")}>
            <Icon name={full ? "fullscreen-exit" : "maximize"} />
          </ToolbarButton>
        </>}
      </header>
      <WindowErrorBoundary name={windowKindName} className={"floating-content " + contentClassName} key={contentKey} data-pane-size={mode === "mini" ? "mini" : undefined} hidden={tab} render={() => children(!tab)} />
    </section>
    {aside ? <WindowTeardownGuard name={windowKindName} resetKey={innerOpen}><WindowSlot render={() => aside(controls)} /></WindowTeardownGuard> : null}
  </>
})

export default PhoneFloatingWindow

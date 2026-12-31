// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where the agents panel sits: below the top bar, against the dock (or the screen edge while the dock is hidden). A pinned
// panel moves the Desktop over by the compact width; expanded, it lies over the content and the Desktop stays put. An
// unpinned panel closes on Esc and on a click outside it. Start opens and closes it. The panel's content is the agents panel's own.
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react"

import { agentsPanelOf, type AgentsPanelPreferences, type AgentsPanelWidth } from "@chariox/terminal-os-model"

import { ActionControl } from "./action-control.js"
import type { PhoneStartState } from "./agents-panel/phone-start-state.js"
import type { PersonLayout } from "./person-layout.js"
import { FLOATING_TOAST_SELECTOR, useBackdropDismiss, useOutsidePressDismiss } from "./dismiss-gesture.js"
import { leaveMoving } from "./phone-leave.js"
import { usePhoneOverlay } from "./phone-overlay.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

/** What the panel's content can do to its place. */
export type AgentsPanelControls = {
  readonly phone?: PhoneStartState
  readonly width: AgentsPanelWidth
  readonly pinned: boolean
  readonly setWidth: (width: AgentsPanelWidth) => void
  readonly setPinned: (pinned: boolean) => void
  readonly close: () => void
}

export type AgentsPanelState = {
  readonly open: boolean
  readonly preferences: AgentsPanelPreferences
  /** The panel is pinned beside the Desktop, which then moves over by the compact width (and stays there while it is expanded). */
  readonly beside: boolean
  readonly toggle: () => void
  /** Opens or closes the panel, as the dock's menu button does; an agent's `panel.open` calls it. */
  readonly setOpen: (open: boolean) => void
  readonly controls: AgentsPanelControls
}

/** The panel's open state, and its pin and width from the person document's layout section of this device kind. */
export function useAgentsPanel({ device, section, change }: PersonLayout, compact = false, principal: string | null = null, overlay = false): AgentsPanelState {
  const preferences = useMemo(() => agentsPanelOf(section), [section])
  // At tablet widths (<=960px) the panel overlays the workspace instead of pushing it, so keep it closed by default and dismissible.
  const canPin = !compact && !overlay
  const [open, setOpen] = useState(canPin && preferences.pinned)
  const pinned = useRef(preferences.pinned)
  // Before the frame is painted: a panel the person's document closes must not stand open in it.
  useLayoutEffect(() => {
    if (pinned.current === preferences.pinned) return
    pinned.current = preferences.pinned
    setOpen(canPin && preferences.pinned)
  }, [preferences.pinned, canPin])
  const wasOverlay = useRef(overlay)
  useEffect(() => {
    if (wasOverlay.current === overlay) return
    wasOverlay.current = overlay
    setOpen(!overlay && preferences.pinned)
  }, [overlay, preferences.pinned])
  const choose = useCallback((field: "panelPinned" | "panelWidth", value: boolean | AgentsPanelWidth) => {
    // The person's own pin leaves the panel open; only a pin that comes from elsewhere opens or closes it.
    if (typeof value === "boolean") pinned.current = value
    change({ kind: "field", device, field, value })
  }, [change, device])
  const phone = useMemo<PhoneStartState>(() => ({}), [principal])
  const [phoneOpen, setPhoneOpen] = useState(false)
  const setVisible = compact ? setPhoneOpen : setOpen
  const close = useCallback(() => setVisible(false), [setVisible])
  const toggle = useCallback(() => setVisible(value => !value), [setVisible])
  const controls = useMemo<AgentsPanelControls>(() => ({ phone: compact ? phone : undefined, width: compact ? "compact" : preferences.width, pinned: canPin && preferences.pinned, setWidth: width => choose("panelWidth", width), setPinned: pinned => { if (canPin) choose("panelPinned", pinned) }, close }), [preferences, choose, close, compact, canPin, phone])
  const isOpen = compact ? phoneOpen : open
  const beside = canPin && open && preferences.pinned
  return useMemo<AgentsPanelState>(
    () => ({ open: isOpen, preferences, beside, toggle, setOpen: setVisible, controls }),
    [isOpen, preferences, beside, toggle, setVisible, controls],
  )
}

export const AgentsPanelSlot = memo(function AgentsPanelSlot({ panel, start, compact, children }: {
  readonly compact?: boolean
  readonly panel: AgentsPanelState
  /** Start toggles the panel itself, so a click on it is not a click outside. */
  readonly start: () => HTMLElement | null
  readonly children: (controls: AgentsPanelControls) => ReactNode
}) {
  const hostRef = useRef<HTMLDivElement>(null)
  const slot = useRef<HTMLElement>(null), shade = useRef<HTMLDivElement>(null)
  const { open, controls } = panel
  usePhoneOverlay(() => slot.current, Boolean(compact && open), controls.close)
  const leave = useRef<() => void>(undefined)
  useLayoutEffect(() => {
    const element = slot.current, behind = shade.current, host = element?.parentElement
    if (!open || !element || !behind || !host) return
    leave.current = () => {
      // The list of the first picture is replaced by the whole one while the panel is open.
      const list = element.querySelector<HTMLElement>(".agents-list")
      leaveMoving(behind, { host })
      leaveMoving(element, { host, ...(list ? { scroller: list } : {}) })
    }
  }, [open, compact])
  useFastTouchTap(slot, Boolean(compact && open), "[data-start-back], .agents-row, .room-agent-menu-trigger, .agents-section-toggle, .agents-new-room", ".agents-list")
  const backdropDismiss = useBackdropDismiss(() => { controls.close(); start()?.focus() }, { enabled: Boolean(compact && open) })
  useOutsidePressDismiss(
    () => slot.current?.ownerDocument ?? hostRef.current?.ownerDocument,
    Boolean(open && !controls.pinned),
    target => Boolean(
      slot.current?.contains(target)
      || start()?.contains(target)
      || target?.closest?.("[role='menu'], .provider-menu, .app-popup-layer, .phone-agents-backdrop")
      || target?.closest?.(FLOATING_TOAST_SELECTOR),
    ),
    controls.close,
  )
  useEffect(() => {
    const element = slot.current, doc = element?.ownerDocument
    if (!open || controls.pinned || !element || !doc) return
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.defaultPrevented) {
      event.preventDefault()
      if (element.contains(doc.activeElement)) start()?.focus({ preventScroll: true })
      controls.close()
    } }
    doc.addEventListener("keydown", escape)
    return () => { doc.removeEventListener("keydown", escape) }
  }, [open, controls, start])
  return (
    <div ref={hostRef} className="agents-panel-host" style={{ display: "contents" }}>
      {open ? (
        <>
          {compact ? <div ref={shade} className="phone-agents-backdrop" aria-hidden="true" {...backdropDismiss} /> : null}
          <aside ref={slot} className={`agents-panel${controls.pinned ? " pinned" : ""}`} role={controls.phone ? "dialog" : undefined} aria-modal={controls.phone ? true : undefined} aria-label="Agents" data-agents-panel data-phone-start-panel={controls.phone ? true : undefined} data-width={controls.width} data-pinned={controls.pinned}>
            {compact ? <ActionControl action="panel.open"><PhoneAgentsBack onBack={controls.close} leave={leave} /></ActionControl> : null}
            {children(controls)}
          </aside>
        </>
      ) : null}
    </div>
  )
})

const PhoneAgentsBack = memo(function PhoneAgentsBack({ onBack, leave }: { readonly onBack: () => void; readonly leave: RefObject<(() => void) | undefined> }) {
  usePhoneScreenBack(onBack)
  // From inside the panel: the slot's own cleanup runs after React has taken the panel out, and its list has lost its place by then.
  useLayoutEffect(() => () => leave.current?.(), [leave])
  return null
})

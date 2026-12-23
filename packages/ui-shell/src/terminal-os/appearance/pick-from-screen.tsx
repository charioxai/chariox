// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Pick from screen (row 928 + phone B3a): while picking, the Settings window steps aside so the person can outline and pick any part of the UI
// underneath on desktop or phone. Completing the pick on click (while the pick layer still owns the viewport) consumes touch tap clicks
// before Settings restores, preventing tap-through; Esc or Cancel on phone brings Settings back unchanged.
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useLayoutEffect, useRef, useState, type ComponentType, type MouseEvent, type PointerEvent } from "react"
import { createPortal } from "react-dom"
import { lookKit, type Token } from "@chariox/terminal-os-model"

import { tokenLabel } from "./token-rows.js"

/** The parts a person can pick, most specific first, and the token that paints each. */
const parts: readonly (readonly [selector: string, token: string])[] = [
  [".agent-pane, .carry-panel, .center-talk", "ap-text"],
  ["[data-room-pane]", "pane-surface"],
  [".window-header", "window-header-surface"],
  [".system-bar, .phone-bar, .phone-controls", "chrome"],
  [".dock-tile, .desktop-tile", "panel"],
  [".dock", "panel"],
  [".room-panel", "room-panel"],
  [".provider-menu", "panel"],
  [".window-frame", "frame-surface"],
  [".desktop", "desktop"],
]

/** The name's distance below the outlined part, as a tooltip's from its control. */
const gap = 5

type Found = { readonly element: Element; readonly token: Token }

function elementAt(layer: HTMLElement, x: number, y: number): Element | undefined {
  const hits = layer.ownerDocument
    .elementsFromPoint?.(x, y)
    .filter(element => element !== layer && !layer.contains(element) && !element.closest(".customize-pick-outline, [data-pick-bar]"))
  if (!hits || hits.length === 0) return undefined
  // Prefer elements underneath the stepped-aside Settings window.
  return hits.find(element => !element.closest("[data-pick-aside]")) ?? hits[0]
}

function partAt(under: Element | undefined): Found | null {
  if (!under) return null
  for (const [selector, name] of parts) {
    const element = under.closest(selector)
    if (element) return { element, token: lookKit.tokenByName(name)! }
  }
  return null
}

export const PickFromScreen = memo(function PickFromScreen({ phone: phoneProp = false, PhoneBack, onPick, onCancel }: { readonly phone?: boolean; readonly PhoneBack?: ComponentType<{ readonly onBack: () => void }> | undefined; readonly onPick: (token: Token) => void; readonly onCancel: () => void }) {
  const layer = useRef<HTMLDivElement>(null)
  const [found, setFound] = useState<Found | null>(null)
  const [root, setRoot] = useState<HTMLElement | null>(null)
  const [detectedPhone, setDetectedPhone] = useState(false)
  const marker = useRef<HTMLSpanElement>(null)
  const phone = phoneProp || detectedPhone
  useLayoutEffect(() => {
    const osRoot = marker.current?.closest<HTMLElement>(".terminal-os") ?? null
    const settingsFrame = marker.current?.closest<HTMLElement>(".window-frame") ?? null
    setRoot(osRoot)
    const isPhone = phoneProp || Boolean(osRoot?.querySelector(".phone-bar, .phone-controls, .shell[data-phone-window='true']"))
    setDetectedPhone(isPhone)
    settingsFrame?.setAttribute("data-pick-aside", "")
    if (isPhone && settingsFrame) settingsFrame.dataset.appearancePicking = "true"
    osRoot?.setAttribute("data-picking-screen", "")
    osRoot?.ownerDocument.getSelection?.()?.removeAllRanges()
    // HTML `inert` excludes .desktop-home tiles from elementsFromPoint; release it only while the pick layer owns all input.
    const inertHomes = osRoot ? [...osRoot.querySelectorAll<HTMLElement>(".desktop:not([inert]) .desktop-home[inert]")] : []
    for (const home of inertHomes) home.removeAttribute("inert")
    return () => {
      settingsFrame?.removeAttribute("data-pick-aside")
      if (settingsFrame) delete settingsFrame.dataset.appearancePicking
      osRoot?.removeAttribute("data-picking-screen")
      // Restore inert only if Settings still covers Desk after commit; closing Settings while picking leaves Desk interactive.
      const restore = () => {
        if (settingsFrame?.isConnected && !settingsFrame.hidden && !settingsFrame.hasAttribute("data-pick-aside")) {
          for (const home of inertHomes) home.setAttribute("inert", "")
        }
      }
      queueMicrotask(restore)
    }
  }, [phoneProp])
  useEffect(() => {
    const view = root?.ownerDocument.defaultView
    if (!view) return
    const escape = (event: KeyboardEvent) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel() } }
    view.addEventListener("keydown", escape, true)
    return () => view.removeEventListener("keydown", escape, true)
  }, [root, onCancel])
  const hover = (event: PointerEvent<HTMLDivElement>) => setFound(partAt(elementAt(event.currentTarget, event.clientX, event.clientY)))
  const down = (event: PointerEvent<HTMLDivElement>) => {
    event.stopPropagation()
    setFound(partAt(elementAt(event.currentTarget, event.clientX, event.clientY)))
  }
  const click = (event: MouseEvent<HTMLDivElement>) => {
    event.preventDefault()
    event.stopPropagation()
    const at = partAt(elementAt(event.currentTarget, event.clientX, event.clientY))
    if (at) onPick(at.token)
  }
  const rect = found?.element.getBoundingClientRect()
  const viewportWidth = root?.ownerDocument.defaultView?.innerWidth ?? 0
  const tipLeft = rect ? (phone && viewportWidth > 0 ? Math.max(8, Math.min(viewportWidth - 180, rect.left)) : rect.left) : 0
  return <>
    <span ref={marker} hidden />
    {PhoneBack ? <PhoneBack onBack={onCancel} /> : null}
    {root ? createPortal(<>
      <div ref={layer} className="customize-pick-layer" data-pick-layer onPointerMove={hover} onPointerDown={down} onClick={click} />
      {found && rect ? <>
        <div className="customize-pick-outline" data-pick-outline={found.token.name} style={{ left: rect.left, top: rect.top, width: rect.width, height: rect.height }} />
        <span className="app-tooltip visible appearance-pick-tooltip" role="tooltip" style={{ left: tipLeft, top: rect.bottom + gap }}>{tokenLabel(found.token.name)}</span>
      </> : null}
      {phone ? <div className="customize-pick-bar" data-pick-bar role="status" onPointerDown={event => event.stopPropagation()}>
        <span>Tap a part to change</span>
        <ActionButton kind="secondary" data-action="pick-cancel" onClick={onCancel}>Cancel</ActionButton>
      </div> : null}
    </>, root) : null}
  </>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// /09/10/11 PCD-08: the popup shows a crop of the shared Tab display. The
// kernel owns the crop; scroll/resize updates never resize that source Tab.
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import type { KernelId, RoomBrowserRegion, RoomBrowserBinding } from "@chariox/terminal-domain"
import type { RoomBrowserClient, RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { RoomBoundBrowserPage } from "../kernel-browser/RoomBoundBrowserPage.js"
import { BrowserPageSurface } from "../kernel-browser/BrowserPageSurface.js"
import type { BrowserPaintMode } from "../kernel-browser/page-runtime.js"
import { browserDeviceScaleFactor } from "../kernel-browser/mirror-policy.js"
import type { BrowserView } from "../kernel-browser/controller.js"
import { watchCardPopups, type CardPopup } from "../kernel-browser/card-popup-follow.js"
import { holdRoomBrowserLink } from "./room-browser-link.js"
import { useCardForeground } from "./card-foreground.js"
import { keepCardForeground } from "../kernel-browser/foreground-claim.js"
import { mirrorWheelHandoffEvent, type MirrorWheelHandoffDetail } from "../kernel-browser/mirror-wheel-handoff.js"
import { ActionControl } from "./action-control.js"
import { useActionFailureNotice } from "./data/data-context.js"
import { ensureInteractionBrowserRegionStyles } from "./interaction-browser-region-styles.js"
import { setBrowserRegionSnapshot, useBrowserCommands } from "./ui-actions/browser-commands.js"
import { reportUiError } from "./ui-error.js"
import { forwardStripWheel } from "./use-strip-wheel.js"
import { wheelHorizontalDominance } from "@chariox/terminal-os-model/dist/room-canvas-wheel.js"

ensureInteractionBrowserRegionStyles()

export type InteractionBrowser = {
  readonly host: RoomBrowserHost
  readonly kernelId: KernelId
  readonly room?: { readonly roomId: string; readonly attachment: () => string | null }
  readonly openFullTab: (tabId: string, generation: number, interactionId?: string, roomBrowser?: { readonly binding: RoomBrowserBinding; readonly region: RoomBrowserRegion }) => void
}

// Row 655: the part of the page the card is anchored on. It never moves under the pointer when the element scrolls or
// shrinks. It follows the element when the element appears or disappears, and grows when the element's region grows
// beyond it (the kernel adds a widget's challenge frame to the region when the checkbox opens it; row 666). While the
// element has no visible area, the card shows the whole page, so the person can take the step that reveals it: a card
// is never an empty box.
export type RegionFrame = { readonly x: number; readonly y: number; readonly width: number; readonly height: number; readonly viewportWidth: number; readonly viewportHeight: number; readonly wholePage: boolean }
export function regionFrame(region: RoomBrowserRegion, previous: RegionFrame | null): RegionFrame {
  const hasArea = region.rect.width > 0 && region.rect.height > 0
  // Only growth in size re-anchors (a widget's challenge opening); a move or a shrink, inside the frame or not, keeps it.
  // A source viewport change reflows the page; its old coordinates no longer frame the same control.
  const grows = (frame: RegionFrame) => region.rect.width > frame.width || region.rect.height > frame.height
  if (previous && previous.viewportWidth === region.viewport_width && previous.viewportHeight === region.viewport_height && previous.wholePage === !hasArea && (previous.wholePage || !grows(previous))) return previous
  return hasArea
    ? { x: region.rect.x, y: region.rect.y, width: region.rect.width, height: region.rect.height, viewportWidth: region.viewport_width, viewportHeight: region.viewport_height, wholePage: false }
    : { x: 0, y: 0, width: region.viewport_width, height: region.viewport_height, viewportWidth: region.viewport_width, viewportHeight: region.viewport_height, wholePage: true }
}

// Where the card's crop scrolls to: the element centred with the page around it; the whole page at its top.
export function popupFrame(region: RoomBrowserRegion, viewport = { width: region.viewport_width, height: region.viewport_height }): RegionFrame {
  return { x: 0, y: 0, width: viewport.width, height: viewport.height, viewportWidth: viewport.width, viewportHeight: viewport.height, wholePage: true }
}

// Row 953: size the card to the projected region at 1:1 with scrolling inside the crop as fallback
// when the region exceeds viewport bounds (replacing row 544 fit-to-card downscaling).
const MIN_REGION_CARD_WIDTH = 560
const MIN_REGION_CROP_HEIGHT = 180
const DEFAULT_REGION_CHROME_X = 28

export function frameScale(frame: RegionFrame, cardWidth: number, _cropMaxHeight = 0): number {
  return frame.width > 0 && cardWidth > 0 ? 1 : 0
}

export function regionCardWidth(frame: RegionFrame, horizontalChrome = DEFAULT_REGION_CHROME_X): number {
  return Math.max(MIN_REGION_CARD_WIDTH, Math.ceil(frame.width) + Math.max(0, Math.ceil(horizontalChrome)))
}

export function regionCropHeight(frame: RegionFrame, cropMaxHeight: number): number {
  const desired = Math.min(frame.viewportHeight, Math.max(frame.height, MIN_REGION_CROP_HEIGHT))
  return cropMaxHeight > 0 ? Math.min(desired, cropMaxHeight) : desired
}

export function cropScroll(frame: RegionFrame, scale: number, cropWidth: number, cropHeight: number): [number, number] {
  if (frame.wholePage) return [0, 0]
  return [Math.max(0, (frame.x + frame.width / 2) * scale - cropWidth / 2), Math.max(0, (frame.y + frame.height / 2) * scale - cropHeight / 2)]
}

// The document a card's page view follows: its tab's live document after a navigation committed under the card's
// current binding, else the binding's own. A rebind (a kernel hot reload, or the kernel catching up with a navigation)
// replaces the binding; a document read under the old one is never shown again (cardcheck: a Direct card stayed on the
// pre-reload document and typing was lost).
export type LiveDocument = { readonly tab: string; readonly document: string; readonly binding: string }
export function shownDocument(region: RoomBrowserRegion, live: LiveDocument | null): string {
  return live?.tab === region.tab_id && live.binding === `${region.generation}:${region.document_id}` ? live.document : region.document_id
}

// Row 666: the card's address line names the page the card shows: its sign-in popup's site while the popup is shown.
export function shownOrigin(region: RoomBrowserRegion, popup: { readonly url: string } | null): string {
  if (popup) { try { const origin = new URL(popup.url).origin; if (origin !== "null") return origin } catch { /* the card's page */ } }
  return region.origin === "null" ? "Local page" : region.origin
}

/**
 * Whether an unconsumed wheel event on an embedded Browser card may be handed to the enclosing Room strip:
 * requires real user input (`isTrusted`), a multi-pane Room (`data-panes > 1`), clearly horizontal intent
 * (`|dx| >= 2 * |dy|` or `Shift + wheel`), and zero horizontal overflow on both the card crop and any
 * mirrored page / inner scroller under the pointer (so scrollable pages keep the swipe, including at edges).
 */
export function canForwardBrowserCardWheel(params: {
  readonly isTrusted: boolean
  readonly dx: number
  readonly dy: number
  readonly shiftKey: boolean
  readonly ctrlKey: boolean
  readonly cropOverflowX: boolean
  readonly docOverflowX: boolean
  readonly stripPaneCount: number
}): boolean {
  if (!params.isTrusted || params.ctrlKey || params.stripPaneCount <= 1) return false
  if (params.cropOverflowX || params.docOverflowX) return false
  const absDx = Math.abs(params.dx)
  if (absDx <= 0) return false
  return params.shiftKey || absDx >= wheelHorizontalDominance * Math.abs(params.dy)
}

function isScrollableOverflow(value: string | undefined): boolean {
  return value === "auto" || value === "scroll" || value === "overlay"
}

/**
 * Whether `start` sits inside a mirrored document (or enclosing same-origin nested iframe / Shadow DOM host)
 * that overflows horizontally — even when already at its scroll edge.
 */
export function hasDocumentHorizontalOverflow(startDoc: Document, start: Node | null, stopDoc: Document | null): boolean {
  let curDoc: Document | null = startDoc
  let curNode: Node | null = start
  while (curDoc && curDoc !== stopDoc) {
    const curView: Window | null = curDoc.defaultView
    const root = curDoc.scrollingElement ?? curDoc.documentElement
    if (root && root.scrollWidth - root.clientWidth > 1) return true
    let cur: Element | null = curNode?.nodeType === 1 ? curNode as Element : curNode?.parentElement ?? null
    while (cur) {
      if (cur !== root && curView && (cur.localName === "input" || isScrollableOverflow(curView.getComputedStyle(cur).overflowX)) && cur.scrollWidth - cur.clientWidth > 1) {
        return true
      }
      cur = cur.parentElement ?? ((cur.getRootNode() as ShadowRoot).host ?? null)
    }
    let frameEl: Element | null = null
    try { frameEl = curView?.frameElement ?? null } catch { frameEl = null }
    curNode = frameEl
    curDoc = frameEl?.ownerDocument ?? null
  }
  return false
}

export const InteractionBrowserRegion = memo(function InteractionBrowserRegion({ region, roomBinding, browser, onOpenFullTab }: { readonly roomBinding?:RoomBrowserBinding; readonly region: RoomBrowserRegion; readonly browser: InteractionBrowser; readonly onOpenFullTab: (tabId: string) => void }) {
  const [unscopedClient, setClient] = useState<RoomBrowserClient | null>(null)
  const client=roomBinding?null:unscopedClient
  const roomAvailable=!roomBinding||browser.room?.roomId===roomBinding.session_id&&!!browser.host.openRoom
  const host = useRef<HTMLDivElement>(null)
  const regionRoot = useRef<HTMLDivElement>(null)
  const regionToken = useRef(Symbol("interaction-browser-region")).current
  // Page updates change what is inside the frame, never the frame under the pointer (see regionFrame).
  const [anchored, setAnchored] = useState(() => regionFrame(region, null))
  useEffect(()=>{if(roomBinding)setAnchored(regionFrame(region,null))},[roomBinding?.session_id,roomBinding?.environment_id])
  const nextFrame = regionFrame(region, anchored)
  if (nextFrame !== anchored) setAnchored(nextFrame)
  const [width, setWidth] = useState(0)
  const [chromeX, setChromeX] = useState(DEFAULT_REGION_CHROME_X)
  const fallbackCropMax = () => typeof window === "undefined" ? 0 : Math.max(120, Math.floor(window.innerHeight - 160))
  const [cropMax, setCropMax] = useState(fallbackCropMax)
  useEffect(() => {
    const element = host.current!
    const popup = element.closest<HTMLElement>("[role=dialog]")
    const body = popup?.querySelector<HTMLElement>(".app-popup-body")
    const num = (value: string) => { const parsed = parseFloat(value); return Number.isFinite(parsed) ? parsed : 0 }
    const resize = () => {
      if (element.ownerDocument.hidden || element.closest("[hidden]")) return
      let available = fallbackCropMax()
      if (popup) {
        const popupStyle = window.getComputedStyle(popup)
        const bodyStyle = body ? window.getComputedStyle(body) : null
        const cropStyle = window.getComputedStyle(element)
        const measuredChromeX = num(popupStyle.borderLeftWidth) + num(popupStyle.borderRightWidth) + (bodyStyle ? num(bodyStyle.paddingLeft) + num(bodyStyle.paddingRight) : 0) + num(cropStyle.borderLeftWidth) + num(cropStyle.borderRightWidth)
        if (measuredChromeX > 0) setChromeX(measuredChromeX)
        const maximum = parseFloat(popupStyle.maxHeight)
        if (Number.isFinite(maximum) && maximum > 0) {
          if (popup.scrollHeight > 0) {
            const borderY = num(popupStyle.borderTopWidth) + num(popupStyle.borderBottomWidth)
            // Row 1330: a phone sheet fills the screen, so its scrollHeight is the screen, not its content; the card's
            // content ends where its last child ends.
            const top = popup.getBoundingClientRect().top
            const contentBottom = Math.max(0, ...Array.from(popup.children, child => child.getBoundingClientRect().bottom - top)) + popup.scrollTop
            const used = contentBottom > 0 ? Math.min(popup.scrollHeight, Math.ceil(contentBottom) + num(popupStyle.paddingBottom)) : popup.scrollHeight
            const nonCrop = Math.max(0, used + borderY - element.offsetHeight)
            available = Math.max(120, Math.floor(maximum - nonCrop))
          } else {
            available = Math.max(120, Math.floor(maximum - 160))
          }
        }
      }
      setCropMax(available)
    }
    const view = element.ownerDocument.defaultView ?? window
    const ObserverCtor = view?.ResizeObserver ?? (typeof ResizeObserver === "function" ? ResizeObserver : null)
    const observer = ObserverCtor ? new ObserverCtor(resize) : null
    if (observer && popup) observer.observe(popup)
    if (observer && body) observer.observe(body)
    view.addEventListener("resize", resize); resize()
    return () => { observer?.disconnect(); view.removeEventListener("resize", resize) }
  }, [])
  const [mode, setMode] = useState<BrowserPaintMode | null>(null)
  const pages = useRef(new Set<{ close(): Promise<void> }>())
  useEffect(() => {
    if(roomBinding)return
    const held = holdRoomBrowserLink(browser.host, browser.kernelId, state => setClient(state.client))
    const owned = pages.current
    return () => { void Promise.allSettled([...owned].map(page => page.close())).then(() => held.close()) }
  }, [browser.host, browser.kernelId,roomBinding?.session_id,roomBinding?.environment_id])
  useEffect(() => {
    const element = host.current!
    const apply = (next: number) => { if (next > 0) setWidth(next) }
    const ObserverCtor = element.ownerDocument.defaultView?.ResizeObserver ?? (typeof ResizeObserver === "function" ? ResizeObserver : null)
    if (!ObserverCtor) {
      if (!element.ownerDocument.hidden && !element.closest("[hidden]")) apply(element.clientWidth)
      return
    }
    const observer = new ObserverCtor(entries => {
      if (element.ownerDocument.hidden || element.closest("[hidden]")) return
      const entry = entries[entries.length - 1]
      const box = entry?.contentBoxSize?.[0]
      const next = box ? box.inlineSize : entry?.contentRect ? entry.contentRect.width : element.clientWidth
      apply(next)
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [])
  useEffect(() => {
    const element = host.current!
    const frames = new Map<HTMLIFrameElement, () => void>()
    const toParentTimestamp = (event: WheelEvent, sourceView: Window | null, parentView: Window | null) => {
      if (!sourceView || !parentView || sourceView === parentView) return event.timeStamp
      const srcOrigin = sourceView.performance?.timeOrigin
      const dstOrigin = parentView.performance?.timeOrigin
      if (Number.isFinite(srcOrigin) && Number.isFinite(dstOrigin) && srcOrigin !== dstOrigin) {
        return srcOrigin + event.timeStamp - dstOrigin
      }
      return event.timeStamp
    }
    const moveCrop = (event: WheelEvent) => {
      if (event.ctrlKey) return
      const unitX = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? element.clientWidth : 1
      const unitY = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? element.clientHeight : 1
      const dx = event.deltaX || (event.shiftKey ? event.deltaY : 0)
      const dy = event.shiftKey && !event.deltaX ? 0 : event.deltaY
      const maxX = Math.max(0, element.scrollWidth - element.clientWidth)
      const maxY = Math.max(0, element.scrollHeight - element.clientHeight)
      const canX = dx > 0 ? element.scrollLeft < maxX - 1 : dx < 0 ? element.scrollLeft > 1 : false
      const canY = dy > 0 ? element.scrollTop < maxY - 1 : dy < 0 ? element.scrollTop > 1 : false
      if (!canX && !canY) return
      const x = Math.max(0, Math.min(maxX, element.scrollLeft + dx * unitX))
      const y = Math.max(0, Math.min(maxY, element.scrollTop + dy * unitY))
      event.preventDefault(); event.stopImmediatePropagation()
      element.scrollTo(x, y)
    }
    const hasScrollRoom = (scroller: Element, dx: number, dy: number, isRoot: boolean, view: Window | null) => {
      const style = !isRoot && view ? view.getComputedStyle(scroller) : null
      const allowX = isRoot || isScrollableOverflow(style?.overflowX)
      const allowY = isRoot || isScrollableOverflow(style?.overflowY)
      const canX = allowX && (dx > 0 ? scroller.scrollLeft < scroller.scrollWidth - scroller.clientWidth - 0.5 : dx < 0 ? scroller.scrollLeft > 0.5 : false)
      const canY = allowY && (dy > 0 ? scroller.scrollTop < scroller.scrollHeight - scroller.clientHeight - 0.5 : dy < 0 ? scroller.scrollTop > 0.5 : false)
      return canX || canY
    }
    const tryForwardMirroredWheel = (event: WheelEvent, doc: Document): boolean => {
      const shiftHorizontal = event.shiftKey && !event.deltaX
      const dx = shiftHorizontal ? event.deltaY : event.deltaX
      const dy = shiftHorizontal ? 0 : event.deltaY
      const strip = regionRoot.current?.closest<HTMLElement>(".room-strip") ?? null
      const stripPaneCount = strip ? Number(strip.dataset.panes ?? "0") : 0
      const cropOverflowX = element.scrollWidth - element.clientWidth > 1
      const docOverflowX = hasDocumentHorizontalOverflow(doc, event.target as Node | null, element.ownerDocument)
      if (!canForwardBrowserCardWheel({
        isTrusted: event.isTrusted,
        dx,
        dy,
        shiftKey: event.shiftKey,
        ctrlKey: event.ctrlKey,
        cropOverflowX,
        docOverflowX,
        stripPaneCount,
      })) return false
      const parentAt = toParentTimestamp(event, doc.defaultView, element.ownerDocument.defaultView)
      const handled = forwardStripWheel(regionRoot.current, {
        dx: event.deltaX,
        dy: event.deltaY,
        deltaMode: event.deltaMode,
        shiftKey: event.shiftKey,
        ctrlKey: event.ctrlKey,
        at: parentAt,
      })
      if (handled) {
        event.preventDefault()
        event.stopPropagation()
      }
      return handled
    }
    const onMirrorWheelHandoff = (event: Event) => {
      const detail = (event as CustomEvent<MirrorWheelHandoffDetail>).detail
      if (!detail || detail.event.defaultPrevented || detail.event.ctrlKey) return
      if (tryForwardMirroredWheel(detail.event, detail.doc)) {
        event.preventDefault()
      }
    }
    // Row 655 + 953: once the crop reaches its scroll limit, wheel reaches the mirrored page or video canvas
    // underneath; if the page itself is also at its limit, contain vertical/diagonal wheel inside the card, while
    // forwarding trusted clearly horizontal Room swipes from a mirrored iframe to a multi-pane Room strip when
    // nothing in the card overflows horizontally (Row 3289). Video cards stay unchanged because their remote DOM
    // overflow is unknown.
    const contain = (event: WheelEvent) => {
      if (event.defaultPrevented || event.ctrlKey) return
      const target = event.currentTarget
      const doc = target && typeof (target as Window).document === "object" ? (target as Window).document : null
      const shiftHorizontal = event.shiftKey && !event.deltaX
      const dx = shiftHorizontal ? event.deltaY : event.deltaX
      const dy = shiftHorizontal ? 0 : event.deltaY
      const view = doc?.defaultView ?? element.ownerDocument.defaultView
      if (doc && (event.deltaMode !== 0 || shiftHorizontal)) {
        const root = doc.scrollingElement
        const start = event.target as Node | null
        for (let cur: Element | null = start?.nodeType === 1 ? start as Element : start?.parentElement ?? null; cur; cur = cur.parentElement ?? ((cur.getRootNode() as ShadowRoot).host ?? null)) {
          if (hasScrollRoom(cur, dx, dy, cur === root, view)) return
        }
        if (root && hasScrollRoom(root, dx, dy, true, view)) return
      }
      if (doc && tryForwardMirroredWheel(event, doc)) return
      event.preventDefault()
    }
    element.addEventListener("wheel", moveCrop, { capture: true, passive: false })
    element.addEventListener("wheel", contain, { passive: false })
    element.addEventListener(mirrorWheelHandoffEvent, onMirrorWheelHandoff)
    const docObservers = new Map<Document, MutationObserver>()
    const collectFrames = (scope: ParentNode, seen: Set<HTMLIFrameElement>, seenDocs: Set<Document>) => {
      for (const frame of Array.from(scope.querySelectorAll("iframe"))) {
        if (seen.has(frame)) continue
        seen.add(frame)
        try {
          const innerDoc = frame.contentDocument
          if (innerDoc && !seenDocs.has(innerDoc)) {
            seenDocs.add(innerDoc)
            collectFrames(innerDoc, seen, seenDocs)
          }
        } catch { /* cross-origin iframe */ }
      }
    }
    const watch = () => {
      const seen = new Set<HTMLIFrameElement>()
      const seenDocs = new Set<Document>()
      collectFrames(element, seen, seenDocs)
      for (const [frame, release] of Array.from(frames.entries())) {
        if (!seen.has(frame)) { release(); frames.delete(frame) }
      }
      for (const [doc, obs] of Array.from(docObservers.entries())) {
        if (!seenDocs.has(doc)) { obs.disconnect(); docObservers.delete(doc) }
      }
      for (const frame of seen) {
        if (frames.has(frame)) continue
        const bind = () => {
          try {
            frame.contentWindow?.removeEventListener("wheel", moveCrop, true)
            frame.contentWindow?.removeEventListener("wheel", contain, false)
            frame.contentWindow?.addEventListener("wheel", moveCrop, { capture: true, passive: false })
            frame.contentWindow?.addEventListener("wheel", contain, { passive: false })
          } catch { /* cross-origin iframe */ }
          watch()
        }
        frame.addEventListener("load", bind)
        try {
          frame.contentWindow?.removeEventListener("wheel", moveCrop, true)
          frame.contentWindow?.removeEventListener("wheel", contain, false)
          frame.contentWindow?.addEventListener("wheel", moveCrop, { capture: true, passive: false })
          frame.contentWindow?.addEventListener("wheel", contain, { passive: false })
        } catch { /* cross-origin iframe */ }
        frames.set(frame, () => {
          frame.removeEventListener("load", bind)
          try {
            frame.contentWindow?.removeEventListener("wheel", moveCrop, true)
            frame.contentWindow?.removeEventListener("wheel", contain, false)
          } catch { /* cross-origin iframe */ }
        })
      }
      for (const doc of seenDocs) {
        if (docObservers.has(doc) || !doc.documentElement) continue
        const obs = new MutationObserver(watch)
        obs.observe(doc.documentElement, { childList: true, subtree: true })
        docObservers.set(doc, obs)
      }
    }
    const observer = new MutationObserver(watch); observer.observe(element, { childList: true, subtree: true }); watch()
    return () => {
      observer.disconnect()
      for (const obs of docObservers.values()) obs.disconnect()
      docObservers.clear()
      element.removeEventListener("wheel", moveCrop, true)
      element.removeEventListener("wheel", contain, false)
      element.removeEventListener(mirrorWheelHandoffEvent, onMirrorWheelHandoff)
      for (const release of frames.values()) release()
      frames.clear()
    }
  }, [])
  // The card's page navigates (a sign-in redirects, a challenge loads): the view follows its tab's live document, so the
  // follow watchdog never mistakes the card's first document for a page the view failed to follow and re-attaches in a loop.
  const [live, setLive] = useState<LiveDocument | null>(null)
  const binding = `${region.generation}:${region.document_id}`
  const onNavigation = useCallback((phase: "link" | "committed", view: BrowserView, document?: string) => { if (phase === "committed" && document) setLive({ tab: view.tab.tab_id, document, binding }) }, [binding])
  // Row 545: a popup the card's page opens (Google sign-in) is shown here while it lives; closing it returns to the card's tab.
  const [unscopedPopup, setPopup] = useState<CardPopup | null>(null)
  const popup=roomBinding?null:unscopedPopup
  useEffect(() => client ? watchCardPopups(client, region.tab_id, region.generation, setPopup) : undefined, [client, region.tab_id, region.generation])
  const [popupViewport, setPopupViewport] = useState<{ tab: string; width: number; height: number } | null>(null)
  const onViewport = useCallback((size: { width: number; height: number }, view: BrowserView) => {
    if (!popup || view.tab.tab_id !== popup.tab_id) return
    setPopupViewport(previous => previous?.tab === popup.tab_id && previous.width === size.width && previous.height === size.height
      ? previous : { tab: popup.tab_id, ...size })
  }, [popup?.tab_id])
  // A popup the page opened (a Google sign-in) is its own page: the opener element's place means nothing in it.
  const frame = useMemo(() => popup ? popupFrame(region, popupViewport?.tab === popup.tab_id ? popupViewport : undefined) : anchored, [popup?.tab_id, popupViewport, anchored, region.viewport_width, region.viewport_height])
  const shownTab = popup ?? { tab_id: region.tab_id, document_id: shownDocument(region, live), url: region.origin }
  const view = useMemo<BrowserView | null>(() => client ? { client, generation: region.generation, deviceScaleFactor: browserDeviceScaleFactor(),
    tab: { tab_id: shownTab.tab_id, document_id: shownTab.document_id, url: shownTab.url, title: "" } } : null, [client, region.generation, shownTab.tab_id, shownTab.document_id, shownTab.url])
  const viewport = useMemo(() => popup ? { width: frame.width, height: frame.height } : { width: region.viewport_width, height: region.viewport_height }, [popup !== null, frame.width, frame.height, region.viewport_width, region.viewport_height])
  const track = useCallback((page: { close(): Promise<void> }) => { pages.current.add(page); return async () => { await page.close(); pages.current.delete(page) } }, [])
  useEffect(()=>{if(roomBinding)setMode(null)},[roomBinding?.session_id,roomBinding?.environment_id,region.generation,region.document_id])
  const onRoomPaint=useCallback(()=>setMode("video"),[])
  const onMode = useCallback((value: BrowserPaintMode) => setMode(value), [])
  const claimCard = useCardForeground(client, shownTab.tab_id, region.generation, mode === "mirror" || mode === "video")
  const onError = useCallback((message: string) => { if (message) reportUiError("interaction.browser-region", message) }, [])
  const notify = useActionFailureNotice()
  const onInputLost = useCallback((message: string) => notify?.(message), [notify])
  const scale = frameScale(frame, width, cropMax)
  const cardWidth = regionCardWidth(frame, chromeX)
  const cropHeight = regionCropHeight(frame, cropMax)
  useLayoutEffect(() => {
    const popup = host.current?.closest<HTMLElement>("[role=dialog]")
    if (!popup) return
    popup.style.width = `${cardWidth}px`
    return () => { popup.style.removeProperty("width") }
  }, [cardWidth])
  useLayoutEffect(() => {
    ensureInteractionBrowserRegionStyles()
    // The element sits in the middle of the card with the page around it (a challenge's Verify button below its
    // pictures shows the pictures too); the whole page opens at its top.
    const element = host.current
    if (!element) return
    const [x, y] = cropScroll(frame, scale, element.clientWidth, element.clientHeight)
    element.scrollTo(x, y)
  }, [frame, scale, view, width, cropHeight])
  const openFullTab = () => { if (!roomBinding) keepCardForeground(); onOpenFullTab(shownTab.tab_id) }
  const originLabel = shownOrigin(region, popup)
  useEffect(() => {
    setBrowserRegionSnapshot(regionToken, { ref: region.ref, tabId: shownTab.tab_id, origin: originLabel, roomAvailable })
    return () => setBrowserRegionSnapshot(regionToken, null)
  }, [regionToken, region.ref, shownTab.tab_id, originLabel, roomAvailable])
  useBrowserCommands(regionRoot, envelope => {
    if (envelope.command.kind !== "tabShow") return
    envelope.handled = true
    if (!roomAvailable) {
      envelope.code = "room_browser_unavailable"
      envelope.message = "The Room Browser is not available for this interaction card."
      return
    }
    openFullTab()
    envelope.detail = { tab_id: shownTab.tab_id, region: region.ref, opened_full_tab: true }
  })
  return <div ref={regionRoot} className="interaction-browser-region" data-browser-region={region.ref} data-browser-tab-id={shownTab.tab_id} data-region-frame={frame.wholePage ? "page" : "element"} onPointerDownCapture={claimCard} onKeyDownCapture={claimCard}>
    <div className="interaction-browser-address"><span>{originLabel}</span><ActionControl action="browser.tab_show"><button type="button" disabled={!roomAvailable} onClick={openFullTab}>Open full tab</button></ActionControl></div>
    <div ref={host} className="interaction-region-crop" style={{ height: cropHeight, maxHeight: cropMax }}>
      {!client && !roomBinding || mode !== "mirror" && mode !== "video" ? <p className="interaction-region-status" role="status">{!client && !roomBinding || mode === null ? "Connecting to page…" : "The page is reconnecting. You can continue in the full tab."}</p> : null}
      {(view || roomBinding && browser.room) && width > 0 ? <div className="interaction-region-scroll" style={{ width: viewport.width * scale, height: viewport.height * scale }}>
        <div className="interaction-region-page" style={{ width: viewport.width, height: viewport.height, transform: `scale(${scale})` }}>
        {roomBinding && browser.room ? <RoomBoundBrowserPage key={JSON.stringify([roomBinding,region.generation,region.document_id])} host={browser.host} kernelId={browser.kernelId} binding={roomBinding} region={region} context={browser.room} onPaint={onRoomPaint} onError={onError}/> : view ? <BrowserPageSurface view={view} current={false} fixedViewport={viewport} quiet track={track} onMode={onMode} onError={onError} onInputLost={onInputLost} onNavigation={onNavigation} onActivity={claimCard} onViewport={onViewport} /> : null}
        </div>
      </div> : null}
    </div>
  </div>
})

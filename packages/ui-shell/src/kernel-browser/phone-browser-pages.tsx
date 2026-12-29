// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type ReactNode, type RefObject } from "react"
import { createPortal } from "react-dom"
import { IconArrowLeft, IconArrowRight, IconPlus, IconReload, IconWorld, IconX } from "@tabler/icons-react"
import { Overlay } from "../terminal-os/overlay.js"
import { useHeadStyle, warmHeadStyle } from "../terminal-os/head-style.js"
import { windowPreview } from "../terminal-os/window-preview.js"
import type { KernelBrowserController } from "./controller.js"
import type { BrowserAgentLine } from "./tab-text.js"

const TILE_SWIPE_LOCK_PX = 12
const TILE_SWIPE_RATIO = 1.5
const TILE_SWIPE_DISMISS_PX = 64

const browserControlsUrlCounts = new WeakMap<HTMLElement, number>()
const browserControlsAddressCounts = new WeakMap<HTMLElement, number>()

function acquireDatasetFlag(counts: WeakMap<HTMLElement, number>, element: HTMLElement, key: "phoneBrowserUrl" | "phoneBrowserAddress"): () => void {
  const next = (counts.get(element) ?? 0) + 1
  counts.set(element, next)
  element.dataset[key] = "true"
  return () => {
    const remaining = (counts.get(element) ?? 1) - 1
    if (remaining <= 0) {
      counts.delete(element)
      delete element.dataset[key]
    } else {
      counts.set(element, remaining)
    }
  }
}

function hasRenderedSurface(source: HTMLElement): boolean {
  for (const frame of source.querySelectorAll<HTMLIFrameElement>("iframe")) {
    if (frame.style.visibility !== "hidden" && (frame.contentDocument?.body?.childNodes.length ?? 0) > 0) return true
  }
  for (const canvas of source.querySelectorAll<HTMLCanvasElement>("canvas")) {
    if (canvas.width > 0 && canvas.height > 0 && !canvas.hidden) return true
  }
  for (const video of source.querySelectorAll<HTMLVideoElement>("video")) {
    if ((video.srcObject || video.readyState > 0) && !video.hidden) return true
  }
  return false
}

function compactAddress(raw: string): string {
  const trimmed = raw.trim()
  if (!trimmed || trimmed === "about:blank") return ""
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol === "about:") return ""
    const host = parsed.hostname.replace(/^www\./, "")
    return parsed.port ? `${host}:${parsed.port}` : host || trimmed
  } catch {
    return trimmed
  }
}

export const phoneBrowserStyles = `
@media (max-width: 700px) {
  /* Row 2535: keep the prompt reserve even when folded so the floating "Show prompt" pill never covers bottom-right Browser controls. */
  .terminal-os .workspace-browser { padding: 0 0 var(--phone-prompt-reserve, calc(var(--px) * 64)); box-sizing: border-box; }
  .terminal-os .phone-controls[data-phone-browser-url="true"] > .phone-window-title { display: none; }
  /* The field that is written in lies over the whole row; nothing under it moves. */
  .terminal-os .phone-browser-url-edit {
    position: absolute; inset: 0; display: flex; align-items: center; gap: calc(var(--px) * 4); height: var(--touch-target);
    padding: 0 0 0 calc(var(--px) * 14); box-sizing: border-box; overflow: hidden; border: var(--rule); border-radius: var(--button-curve, calc(var(--px) * 22)); corner-shape: var(--cut, round); color: var(--ink);
  }
  .terminal-os[data-look] .shell .phone-controls > .phone-browser-url-edit.phone-browser-url-edit,
  .terminal-os .phone-browser-inline-header > .phone-browser-url-edit { background: var(--panel); }
  .terminal-os .phone-browser-inline-header > .phone-browser-url-edit { inset: var(--density-radius) var(--density-gap); }
  .terminal-os :is(.phone-controls, .phone-browser-inline-header) > .phone-browser-url-edit.phone-browser-url-edit:not([data-editing]) { opacity: 0; pointer-events: none; }
  /* Under the open field the row is not drawn: its corners and shadows would show around the field's own. */
  .terminal-os :is(.phone-controls, .phone-browser-inline-header)[data-phone-browser-address] > :not(.phone-browser-url-edit) { opacity: 0; }
  .terminal-os .phone-browser-history { flex: none; display: flex; align-items: center; padding: 0; overflow: hidden; }
  .terminal-os .phone-browser-history button {
    display: grid; place-items: center; width: var(--touch-target); height: var(--touch-target); padding: 0;
    border: 0; background: transparent; color: var(--ink);
  }
  .terminal-os .phone-browser-history button:disabled { color: var(--muted); opacity: 0.5; }
  .terminal-os .phone-browser-history button:not(:disabled):active { background: var(--surface-selected); }
  .terminal-os .phone-controls .phone-browser-tabs-blob {
    flex: none; display: grid; place-items: center;
    width: var(--touch-target); height: var(--touch-target); padding: 0; color: var(--ink);
  }
  .terminal-os .phone-controls .phone-browser-tabs-blob:active { background: var(--surface-selected); }
  .terminal-os .phone-controls .phone-browser-url-blob {
    flex: 1; position: relative; display: flex; align-items: center; gap: calc(var(--px) * 4);
    min-width: 0; height: var(--touch-target); padding: 0 calc(var(--px) * 4) 0 var(--density-gap); box-sizing: border-box; overflow: hidden;
    color: var(--ink);
  }
  .terminal-os .phone-browser-inline-header {
    position: relative; display: flex; align-items: center; gap: var(--density-gap); padding: var(--density-radius) var(--density-gap);
    background: var(--chrome); border-bottom: var(--rule);
  }
  .terminal-os .phone-browser-inline-header .phone-browser-tabs-blob {
    flex: none; display: grid; place-items: center; width: var(--touch-target); height: var(--touch-target); padding: 0;
    border: var(--rule); border-radius: calc(var(--px) * 22); background: var(--panel); color: var(--ink);
  }
  .terminal-os .phone-browser-inline-header .phone-browser-url-blob {
    flex: 1; min-width: 0; position: relative; display: flex; align-items: center; gap: calc(var(--px) * 4);
    height: var(--touch-target); padding: 0 calc(var(--px) * 4) 0 var(--density-gap); border: var(--rule); border-radius: calc(var(--px) * 22);
    background: var(--panel); color: var(--ink); box-sizing: border-box; overflow: hidden;
  }
  .terminal-os .phone-browser-tab-count {
    display: inline-grid; place-items: center; min-width: calc(var(--px) * 21); height: calc(var(--px) * 21); padding: 0 calc(var(--px) * 4);
    box-sizing: border-box; border: calc(var(--px) * 1.5) solid currentColor; border-radius: var(--density-radius);
    font-size: var(--ui-text-small); font-weight: 700; line-height: 1; font-variant-numeric: tabular-nums;
  }
  .terminal-os .phone-browser-url-icon {
    flex: none; display: inline-grid; place-items: center; width: calc(var(--px) * 18); height: calc(var(--px) * 18); color: var(--muted);
  }
  .terminal-os .phone-browser-url-icon img { display: block; width: calc(var(--px) * 15); height: calc(var(--px) * 15); border-radius: calc(var(--px) * 3); }
  .terminal-os .phone-browser-url-text { flex: 1; min-width: 0; padding: 0 calc(var(--px) * 2); overflow: hidden; font-size: var(--ui-text); text-align: start; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .phone-browser-url-text[data-empty] { color: var(--muted); }
  .terminal-os .phone-browser-url-edit .kernel-browser-omnibox {
    flex: 1; min-width: 0; height: 100%; padding: 0 calc(var(--px) * 2); border: 0; border-radius: 0;
    background: transparent; color: var(--ink); font: inherit; font-size: var(--ui-text); outline: none;
    text-overflow: ellipsis;
  }
  .terminal-os .phone-browser-url-edit .kernel-browser-omnibox:focus { outline: none; }
  /* The clear button lies over the end of the field, whose text ends before it: the field keeps its width when a tap brings the button. */
  .terminal-os .phone-browser-url-edit[data-editing] .kernel-browser-omnibox { padding-inline-end: calc(var(--touch-target) + var(--px) * 6); }
  .terminal-os .phone-browser-url-edit > .phone-browser-url-action { position: absolute; inset-block-start: 0; inset-inline-end: 0; }
  .terminal-os .phone-browser-url-edit .kernel-browser-omnibox::placeholder { color: var(--muted); }
  .terminal-os .phone-browser-url-action {
    flex: none; display: grid; place-items: center; width: var(--touch-target); min-width: var(--touch-target); height: var(--touch-target); margin-block: calc(var(--px) * -1); padding: 0;
    border: 0; border-radius: calc(var(--px) * 22); background: transparent; color: var(--muted);
  }
  .terminal-os .phone-browser-url-action:active { background: var(--surface-selected); color: var(--ink); }
  .terminal-os :is(.phone-browser-url-blob, .phone-browser-url-edit) .kernel-browser-tab-loading-bar { top: auto; bottom: 0; height: calc(var(--px) * 2); }
  .terminal-os .phone-browser-url-icon .kernel-browser-tab-loading-spinner { position: static; width: calc(var(--px) * 15); height: calc(var(--px) * 15); margin: 0; box-sizing: border-box; }
  .terminal-os .phone-browser-pages { display: flex; flex-direction: column; gap: var(--ap-gap); }
  .terminal-os .phone-browser-sheet-actions {
    display: flex; align-items: center; gap: var(--density-gap); margin-bottom: var(--density-gap);
  }
  .terminal-os .phone-browser-sheet-actions .phone-browser-new-tab { margin-left: auto; }
  .terminal-os .phone-browser-tabs-list {
    display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); column-gap: var(--density-gap); row-gap: 0; padding: calc(var(--px) * 2);
  }
  .terminal-os .phone-browser-page-row {
    position: relative; grid-row: span 2; display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: subgrid; min-width: 0;
    margin-bottom: var(--density-gap); border: var(--rule); border-radius: calc(var(--density-gap) * 1.5);
    background: var(--panel); overflow: hidden; touch-action: pan-y;
    transition: translate var(--move-duration, var(--desk-slide-duration)) ease-out, opacity var(--move-duration, var(--desk-slide-duration)) ease-out;
  }
  .terminal-os .phone-browser-page-row[data-swiping="true"] { transition: none; }
  .terminal-os .phone-browser-page-row[data-selected] {
    border-color: var(--accent); outline: calc(var(--px) * 1.5) solid var(--accent); outline-offset: calc(var(--px) * -1.5);
  }
  .terminal-os .phone-browser-tile-head {
    display: flex; align-items: center; gap: calc(var(--px) * 4);
    min-height: var(--touch-target); padding: calc(var(--px) * 2) 0 calc(var(--px) * 2) var(--density-gap);
    border-bottom: var(--rule); background: var(--chrome);
  }
  .terminal-os .phone-browser-page-row[data-selected] .phone-browser-tile-head {
    background: var(--surface-selected);
  }
  .terminal-os .phone-browser-page-meta { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: calc(var(--px) * 1); }
  .terminal-os .phone-browser-page-title { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .phone-browser-page-row small {
    display: block; color: var(--muted); font-size: var(--ui-text-small); overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  }
  .terminal-os .phone-browser-page-close {
    flex: none; display: grid; place-items: center; width: var(--touch-target); height: var(--touch-target);
    border: 0; background: transparent; color: var(--muted); font-size: var(--ui-text);
  }
  .terminal-os .phone-browser-tile-screen {
    position: relative; aspect-ratio: 3 / 4; background: var(--paper); overflow: hidden;
  }
  .terminal-os .phone-browser-tile-preview {
    position: absolute; inset: 0; display: grid; place-items: center; overflow: hidden; background: var(--paper);
  }
  .terminal-os .phone-browser-tile-fallback {
    display: flex; flex-direction: column; align-items: center; gap: var(--density-radius);
    width: 100%; max-width: 100%; min-width: 0; padding-inline: var(--density-gap); box-sizing: border-box;
    color: var(--muted); text-align: center;
  }
  .terminal-os .phone-browser-tile-fallback small { max-width: 100%; }
  .terminal-os .phone-browser-tile-fallback img { width: calc(var(--px) * 28); height: calc(var(--px) * 28); border-radius: calc(var(--px) * 6); }
  .terminal-os .phone-browser-tile-preview[data-has-preview="true"] > .phone-browser-tile-fallback { display: none; }
  .terminal-os .phone-browser-tile-surface {
    position: absolute; inset: 0 auto auto 0; transform-origin: top left; pointer-events: none;
  }
  .terminal-os .phone-browser-tile-open {
    position: absolute; inset: 0; width: 100%; height: 100%; padding: 0; border: 0; background: transparent;
  }
  .terminal-os .phone-browser-sheet-footer {
    display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap);
    margin-top: var(--ap-gap); padding-top: var(--ap-gap); border-top: var(--rule);
  }
  .terminal-os .phone-browser-pages :is(.button-secondary.button-secondary, .button-inverted.button-inverted) {
    min-width: var(--touch-target); height: var(--touch-target); min-height: var(--touch-target);
    padding: 0 var(--ap-gap); box-sizing: border-box;
  }
  .terminal-os :is(.phone-browser-pages, .phone-browser-logins) :is(button, input) { min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os .phone-browser-pages .kernel-browser-session { display: inline-flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); height: auto; }
  .terminal-os .phone-browser-logins-list {
    display: flex; flex-direction: column; gap: var(--density-gap);
  }
  .terminal-os .phone-browser-logins [role="menuitem"] {
    display: flex; align-items: center; justify-content: flex-start; width: 100%; min-height: var(--touch-target);
    padding: var(--density-pad-block) var(--density-pad-inline); box-sizing: border-box;
    border: var(--rule); border-radius: var(--density-radius);
    background: var(--paper); color: var(--ink); font: inherit; font-weight: 500; text-align: left;
  }
  .terminal-os .phone-browser-logins [role="menuitem"]:active { background: var(--surface-selected); }
  .terminal-os .phone-browser-logins [role="menuitem"]:disabled { opacity: 0.6; }
  .terminal-os .phone-browser-logins [role="status"] { margin: 0; color: var(--muted); }
}
@media (max-width: 700px) and (prefers-reduced-motion: reduce) {
  .terminal-os .phone-browser-page-row { transition: none; }
}
`
warmHeadStyle("phone-browser-pages", phoneBrowserStyles)

export function PhoneBrowserPages({
  addressRef,
  onAddressNode,
  url,
  editing,
  loading,
  headerAvailable,
  chooseRoom,
  controller,
  historyAvailable,
  session,
  label,
  agentLine,
  onUrlChange,
  onUrlFocus,
  onUrlBlur,
  onSubmit,
  onHistory,
  onReload,
  onNewTab,
  onSelectTab,
  onCloseTab,
}: {
  addressRef: RefObject<HTMLInputElement | null>
  onAddressNode?: ((node: HTMLInputElement | null) => void) | undefined
  url: string
  editing: boolean
  loading: boolean
  headerAvailable: boolean
  chooseRoom?: (() => void) | undefined
  controller: KernelBrowserController
  historyAvailable: boolean
  session: ReactNode | ((close: () => void) => ReactNode)
  label: (tab: { title: string; url: string }) => string
  agentLine?: ((actor: { readonly actor_id: string; readonly display_label: string }) => BrowserAgentLine | undefined) | undefined
  onUrlChange: (value: string) => void
  onUrlFocus: (hasValue: boolean) => void
  onUrlBlur: () => void
  /** `browser` is the window that gets the focus: what is typed there next is for the page this address opens. */
  onSubmit: (value: string, browser: HTMLElement | null) => void
  onHistory: (direction: "back" | "forward") => void
  onReload: () => void
  onNewTab: () => void
  onSelectTab: (id: string) => void
  onCloseTab: (id: string) => void
}) {
  const [open, setOpen] = useState(false)
  const anchorRef = useRef<HTMLSpanElement>(null)
  const gridRef = useRef<HTMLDivElement>(null)
  const swallowedSwipe = useRef(false)
  const tileDrag = useRef<{ id: number; x: number; y: number; tile: HTMLElement; tabId: string; locked: boolean; width: number } | null>(null)
  const [portal, setPortal] = useState<{ target: HTMLElement | null; active: boolean }>({ target: null, active: false })
  const computePortalRef = useRef<(() => void) | null>(null)
  const typedSinceFocusRef = useRef(false)
  useHeadStyle("phone-browser-pages", phoneBrowserStyles)

  useLayoutEffect(() => {
    const el = anchorRef.current
    if (!el) return
    const shell = el.closest<HTMLElement>(".shell")
    const compute = () => {
      const target = shell
        ? (shell.querySelector<HTMLElement>(":scope > .phone-bar-host > .phone-controls, :scope > .phone-controls") ?? null)
        : null
      const hidden = Boolean(el.closest("[hidden]:not([data-phone-service-subtitle]), [inert]"))
      const win = el.closest<HTMLElement>("[data-window-id]")
      const focused = !win || win.dataset.focused === "true"
      const tile = el.closest<HTMLElement>(".room-view-surface")
      const tileFocused = !tile || tile.classList.contains("view-focused")
      const active = Boolean(target && !hidden && focused && tileFocused)
      setPortal(prev => prev.target === target && prev.active === active ? prev : { target, active })
    }
    computePortalRef.current = compute
    compute()
    if (!shell) return () => { computePortalRef.current = null }
    const Observer = el.ownerDocument.defaultView?.MutationObserver ?? globalThis.MutationObserver
    if (!Observer) return () => { computePortalRef.current = null }
    const observer = new Observer(compute)
    // Observe only direct bar host / shell child changes and our own ancestor chain instead of subtree: true on .shell.
    const barHost = shell.querySelector<HTMLElement>(":scope > .phone-bar-host")
    observer.observe(shell, { childList: true })
    if (barHost) observer.observe(barHost, { childList: true })
    for (let node: HTMLElement | null = el.parentElement; node && node !== shell; node = node.parentElement) {
      observer.observe(node, { attributes: true, attributeFilter: ["data-focused", "class", "hidden", "inert"] })
    }
    return () => { computePortalRef.current = null; observer.disconnect() }
  }, [])
  // Row 2465: when the tab sheet closes, PhoneSheetControls clears `inert` in its layout cleanup;
  // recompute portal activity synchronously in the same commit instead of waiting for a MutationObserver microtask
  // so the portaled address field mounts and takes focus before Overlay/PhoneSheet focus-return or the first keystroke.
  useLayoutEffect(() => {
    if (!open) computePortalRef.current?.()
  }, [open])

  useLayoutEffect(() => {
    const target = portal.target
    if (!target || !portal.active) return
    return acquireDatasetFlag(browserControlsUrlCounts, target, "phoneBrowserUrl")
  }, [portal.target, portal.active])
  useLayoutEffect(() => {
    if (portal.target && portal.active && editing) return acquireDatasetFlag(browserControlsAddressCounts, portal.target, "phoneBrowserAddress")
  }, [portal.target, portal.active, editing])

  useLayoutEffect(() => {
    if (portal.target) return
    const browserWin = anchorRef.current?.closest<HTMLElement>(".kernel-browser-window")
    if (!browserWin) return
    browserWin.dataset.inlineHeader = "true"
    return () => { delete browserWin.dataset.inlineHeader }
  }, [portal.target])

  const current = controller.current
  const tabs = controller.tabs.filter(tab => !controller.closing.has(tab.tab_id))
  const tabCount = Math.max(tabs.length, current ? 1 : 0)
  const tabBadge = tabCount > 99 ? "99+" : String(tabCount)
  const tabIdsKey = tabs.map(tab => tab.tab_id).join(",")
  const cannotGoBack = !historyAvailable || !current?.tab.can_go_back
  const cannotGoForward = !historyAvailable || !current?.tab.can_go_forward

  const closeTabTile = (tabId: string) => {
    onCloseTab(tabId)
    if (tabs.length <= 1) setOpen(false)
  }
  const closeTabRef = useRef(closeTabTile)
  closeTabRef.current = closeTabTile

  useLayoutEffect(() => {
    if (!open) return
    const grid = gridRef.current, view = grid?.ownerDocument.defaultView
    const browserWin = anchorRef.current?.closest<HTMLElement>(".kernel-browser-window")
    if (!grid || !view || !browserWin || !view.MutationObserver) return
    const doc = grid.ownerDocument
    const previews: Array<ReturnType<typeof windowPreview>> = []
    let frame = 0
    let closed = false
    const stopPaint = () => {
      if (frame && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(frame)
      frame = 0
    }
    const startPaint = () => {
      if (closed || frame || doc.hidden || typeof view.requestAnimationFrame !== "function") return
      if (!previews.some(preview => preview.needsFrameSync())) return
      const paint = () => {
        if (closed || doc.hidden) { frame = 0; return }
        let keepRunning = false
        for (const preview of previews) {
          if (preview.needsFrameSync()) {
            preview.paint()
            keepRunning = true
          }
        }
        frame = keepRunning ? view.requestAnimationFrame(paint) : 0
      }
      frame = view.requestAnimationFrame(paint)
    }
    // Batch all layout reads before DOM/style writes so N browser tab previews never trigger N forced reflows.
    const sourcesByTab = new Map<string, HTMLElement>()
    for (const el of browserWin.querySelectorAll<HTMLElement>(".kernel-browser-page-surface[data-browser-tab]")) {
      const id = el.dataset.browserTab
      if (id && !sourcesByTab.has(id) && hasRenderedSurface(el)) sourcesByTab.set(id, el)
    }
    const pending: Array<{ surface: HTMLElement; box: HTMLElement | null; source: HTMLElement; srcW: number; srcH: number; scale: number }> = []
    for (const surface of grid.querySelectorAll<HTMLElement>("[data-preview-tab]")) {
      const tabId = surface.dataset.previewTab
      const source = tabId ? sourcesByTab.get(tabId) : undefined
      if (!source) continue
      const box = surface.parentElement
      const srcW = source.clientWidth || view.innerWidth || 390
      const srcH = source.clientHeight || Math.round(srcW * 1.45)
      const boxW = box?.clientWidth || 170
      const scale = Math.min(1, boxW / Math.max(srcW, 1))
      pending.push({ surface, box, source, srcW, srcH, scale })
    }
    const mountedBoxes: HTMLElement[] = []
    for (const item of pending) {
      item.surface.style.width = `${item.srcW}px`
      item.surface.style.height = `${item.srcH}px`
      item.surface.style.transform = `scale(${item.scale})`
      previews.push(windowPreview(item.source, item.surface, { onRefresh: startPaint }))
      if (item.box && item.surface.childNodes.length > 0) {
        item.box.dataset.hasPreview = "true"
        mountedBoxes.push(item.box)
      }
    }
    if (!previews.length) return
    const onVisibilityChange = () => {
      if (doc.hidden) stopPaint()
      else startPaint()
    }
    doc.addEventListener("visibilitychange", onVisibilityChange)
    startPaint()
    return () => {
      closed = true
      doc.removeEventListener("visibilitychange", onVisibilityChange)
      stopPaint()
      previews.forEach(preview => preview.close())
      for (const box of mountedBoxes) delete box.dataset.hasPreview
    }
  }, [open, tabIdsKey])

  useLayoutEffect(() => {
    if (!open) return
    const grid = gridRef.current
    if (!grid) return
    let active: { id: number; x: number; y: number; tile: HTMLElement; tabId: string; locked: boolean; width: number } | null = null
    const reset = (tile: HTMLElement) => {
      tile.style.removeProperty("translate")
      tile.style.removeProperty("opacity")
      delete tile.dataset.swiping
    }
    const findTouch = (list: TouchList, id: number): Touch | undefined => {
      for (let i = 0; i < list.length; i++) if (list[i]?.identifier === id) return list[i]
      return undefined
    }
    const onTouchStart = (event: TouchEvent) => {
      if (event.touches.length !== 1) { if (active) { reset(active.tile); active = null } return }
      const touch = event.touches[0]!
      const target = event.target as HTMLElement | null
      if (target?.closest(".phone-browser-page-close")) return
      const tile = target?.closest<HTMLElement>("[data-phone-tab-tile]")
      const tabId = tile?.dataset.phoneTabTile
      if (!tile || !tabId) return
      swallowedSwipe.current = false
      active = { id: touch.identifier, x: touch.clientX, y: touch.clientY, tile, tabId, locked: false, width: 0 }
    }
    const onTouchMove = (event: TouchEvent) => {
      if (!active) return
      const touch = findTouch(event.touches, active.id)
      if (!touch) return
      const dx = touch.clientX - active.x, dy = touch.clientY - active.y
      if (!active.locked) {
        if (Math.abs(dy) >= TILE_SWIPE_LOCK_PX && Math.abs(dy) >= Math.abs(dx)) {
          reset(active.tile); active = null; return
        }
        if (Math.abs(dx) < TILE_SWIPE_LOCK_PX || Math.abs(dx) <= Math.abs(dy) * TILE_SWIPE_RATIO) return
        active.locked = true
        active.width = active.tile.offsetWidth
        active.tile.dataset.swiping = "true"
      }
      if (event.cancelable) event.preventDefault()
      active.tile.style.translate = `${dx}px 0`
      active.tile.style.opacity = String(Math.max(0.2, 1 - Math.abs(dx) / Math.max(active.width, 160)))
    }
    const finishTouch = (event: TouchEvent, cancelled: boolean) => {
      if (!active) return
      const touch = findTouch(event.changedTouches, active.id)
      if (!touch) return
      const currentSwipe = active
      active = null
      reset(currentSwipe.tile)
      if (!currentSwipe.locked) return
      swallowedSwipe.current = true
      setTimeout(() => { swallowedSwipe.current = false }, 0)
      const dx = touch.clientX - currentSwipe.x
      const threshold = Math.max(TILE_SWIPE_DISMISS_PX, currentSwipe.width * 0.4)
      if (!cancelled && Math.abs(dx) >= threshold) closeTabRef.current(currentSwipe.tabId)
    }
    const onTouchEnd = (event: TouchEvent) => finishTouch(event, false)
    const onTouchCancel = (event: TouchEvent) => finishTouch(event, true)
    grid.addEventListener("touchstart", onTouchStart, { passive: true })
    grid.addEventListener("touchmove", onTouchMove, { passive: false })
    grid.addEventListener("touchend", onTouchEnd, { passive: true })
    grid.addEventListener("touchcancel", onTouchCancel, { passive: true })
    return () => {
      if (active) reset(active.tile)
      grid.removeEventListener("touchstart", onTouchStart)
      grid.removeEventListener("touchmove", onTouchMove)
      grid.removeEventListener("touchend", onTouchEnd)
      grid.removeEventListener("touchcancel", onTouchCancel)
    }
  }, [open])

  const finishPointerDrag = (event: ReactPointerEvent, cancelled: boolean) => {
    if (event.pointerType === "touch") return
    const press = tileDrag.current
    if (!press || press.id !== event.pointerId) return
    tileDrag.current = null
    press.tile.style.removeProperty("translate")
    press.tile.style.removeProperty("opacity")
    delete press.tile.dataset.swiping
    if (!press.locked) return
    swallowedSwipe.current = true
    setTimeout(() => { swallowedSwipe.current = false }, 0)
    const dx = event.clientX - press.x
    const threshold = Math.max(TILE_SWIPE_DISMISS_PX, press.width * 0.4)
    if (!cancelled && Math.abs(dx) >= threshold) closeTabTile(press.tabId)
  }

  const submitAndBlur = (value: string, field?: HTMLInputElement | null) => {
    const browser = anchorRef.current?.closest<HTMLElement>("[data-room-browser]") ?? null
    onSubmit(value, browser)
    const input = field ?? addressRef.current
    input?.blur()
    browser?.focus()
  }

  const tabsButton = (
    <button
      type="button"
      className="phone-browser-tabs-blob"
      data-phone-browser-tabs
      aria-label={`Browser tabs, ${tabCount} open`}
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={() => setOpen(true)}
    >
      <span className="phone-browser-tab-count" aria-hidden="true">{tabBadge}</span>
    </button>
  )

  const loadingMark = (
    <span className="kernel-browser-tab-loading" role="progressbar" aria-label={current ? `Loading ${label(current.tab)}` : "Loading"} aria-busy="true">
      <span className="kernel-browser-tab-loading-bar" />
    </span>
  )
  const shown = compactAddress(url)
  const urlBlob = (
    <button
      type="button"
      className="phone-browser-url-blob"
      aria-label={shown ? `Edit address, ${shown}` : "Enter an address"}
      onClick={() => addressRef.current?.focus()}
    >
      <span className="phone-browser-url-icon" aria-hidden="true">
        {loading ? <span className="kernel-browser-tab-loading-spinner" />
          : headerAvailable && current?.tab.favicon_png_base64
          ? <img src={`data:image/png;base64,${current.tab.favicon_png_base64}`} width={15} height={15} alt="" />
          : <IconWorld size={15} />}
      </span>
      <span className="phone-browser-url-text" data-empty={shown ? undefined : true}>{shown || "Search or enter URL"}</span>
      {loading && !editing ? loadingMark : null}
    </button>
  )
  // Always there and always as wide as the row, so a tap only shows it.
  const urlField = (
    <form
      className="phone-browser-url-edit"
      data-editing={editing || undefined}
      onSubmit={event => {
        event.preventDefault()
        submitAndBlur(url)
      }}
    >
      <input
        ref={node => {
          addressRef.current = node
          onAddressNode?.(node)
        }}
        className="kernel-browser-omnibox"
        aria-label="Browser address"
        placeholder="Search or enter URL"
        inputMode="url"
        enterKeyHint="go"
        spellCheck={false}
        autoComplete="off"
        autoCapitalize="none"
        autoCorrect="off"
        tabIndex={editing ? 0 : -1}
        value={editing ? url : shown}
        onFocus={event => {
          typedSinceFocusRef.current = false
          onUrlFocus(Boolean(url))
          const field = event.currentTarget
          // Select the current URL on tap-to-edit (after React commits the full URL over compact `shown`),
          // while skipping selection if the user already typed or focused an empty New-tab address bar.
          const hadUrl = Boolean(url)
          queueMicrotask(() => {
            if (field.ownerDocument.activeElement === field && hadUrl && !typedSinceFocusRef.current && field.value) {
              field.select()
            }
          })
        }}
        onBlur={() => {
          typedSinceFocusRef.current = false
          onUrlBlur()
        }}
        onChange={event => {
          typedSinceFocusRef.current = true
          onUrlChange(event.target.value)
        }}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.nativeEvent.isComposing) {
            event.preventDefault()
            submitAndBlur(event.currentTarget.value, event.currentTarget)
          } else if (event.key === "Escape") {
            event.preventDefault()
            onUrlBlur()
            event.currentTarget.blur()
          }
        }}
      />
      {editing ? (
        <button
          type="button"
          className="phone-browser-url-action"
          aria-label={url ? "Clear address" : "Cancel address editing"}
          onPointerDown={event => event.preventDefault()}
          onClick={() => {
            if (url) { onUrlChange(""); addressRef.current?.focus() }
            else { onUrlBlur(); addressRef.current?.blur() }
          }}
        >
          <IconX size={16} aria-hidden="true" />
        </button>
      ) : null}
      {loading && editing ? loadingMark : null}
    </form>
  )

  const historyButtons = (
    <div className="phone-browser-history">
      <button type="button" aria-label="Back" disabled={cannotGoBack} onClick={() => onHistory("back")}>
        <IconArrowLeft size={20} aria-hidden="true" />
      </button>
      <button type="button" aria-label="Forward" disabled={cannotGoForward} onClick={() => onHistory("forward")}>
        <IconArrowRight size={20} aria-hidden="true" />
      </button>
    </div>
  )

  return <>
    {portal.target
      ? (portal.active ? createPortal(<>{historyButtons}{urlBlob}{tabsButton}{urlField}</>, portal.target) : null)
      : <div className="phone-browser-inline-header" data-phone-browser-address={editing || undefined}>{tabsButton}{historyButtons}{urlBlob}{urlField}</div>}
    {/* The shell's Window menu lists these actions; its back gesture and Escape use the history pair. */}
    <button type="button" hidden data-phone-service-menu data-phone-service-action aria-label={`Tabs (${tabBadge})`} onClick={() => setOpen(true)}>Tabs</button>
    <button type="button" hidden data-phone-service-action aria-label="Reload" disabled={!current} onClick={onReload}>Reload</button>
    <span ref={anchorRef} hidden data-phone-service-subtitle>{current ? label(current.tab) : ""}</span>
    <button type="button" hidden data-phone-service-back disabled={cannotGoBack} onClick={() => onHistory("back")}>Back</button>
    <button type="button" hidden data-phone-service-forward disabled={cannotGoForward} onClick={() => onHistory("forward")}>Forward</button>
    {open && <Overlay label="Browser tabs" className="phone-browser-pages" onClose={() => setOpen(false)}>
      <div className="phone-browser-sheet-actions">
        <button type="button" className="button-secondary" aria-label="Reload" disabled={!current} onClick={() => { setOpen(false); onReload() }}>
          <IconReload size={18} aria-hidden="true" />
        </button>
        <button type="button" className="button-inverted phone-browser-new-tab" disabled={controller.busy || controller.homeOpening} onClick={() => { setOpen(false); onNewTab() }}>
          <IconPlus size={18} aria-hidden="true" /><span>New tab</span>
        </button>
      </div>
      <div
        ref={gridRef}
        className="phone-browser-tabs-list"
        onPointerDown={event => {
          if (event.pointerType === "touch" || !event.isPrimary || event.button !== 0) return
          const target = event.target as HTMLElement | null
          if (target?.closest(".phone-browser-page-close")) return
          const tile = target?.closest<HTMLElement>("[data-phone-tab-tile]")
          const tabId = tile?.dataset.phoneTabTile
          if (!tile || !tabId) return
          swallowedSwipe.current = false
          tileDrag.current = { id: event.pointerId, x: event.clientX, y: event.clientY, tile, tabId, locked: false, width: 0 }
        }}
        onPointerMove={event => {
          if (event.pointerType === "touch") return
          const press = tileDrag.current
          if (!press || press.id !== event.pointerId) return
          const dx = event.clientX - press.x, dy = event.clientY - press.y
          if (!press.locked) {
            if (Math.abs(dy) >= TILE_SWIPE_LOCK_PX && Math.abs(dy) >= Math.abs(dx)) { tileDrag.current = null; return }
            if (Math.abs(dx) < TILE_SWIPE_LOCK_PX || Math.abs(dx) <= Math.abs(dy) * TILE_SWIPE_RATIO) return
            press.locked = true
            press.width = press.tile.offsetWidth
            press.tile.dataset.swiping = "true"
            event.currentTarget.setPointerCapture?.(event.pointerId)
          }
          press.tile.style.translate = `${dx}px 0`
          press.tile.style.opacity = String(Math.max(0.2, 1 - Math.abs(dx) / Math.max(press.width, 160)))
        }}
        onPointerUp={event => finishPointerDrag(event, false)}
        onPointerCancel={event => finishPointerDrag(event, true)}
        onClickCapture={event => { if (swallowedSwipe.current && !(event.target as Element).closest(".phone-browser-page-close")) { event.stopPropagation(); swallowedSwipe.current = false } }}
      >
        {tabs.map(tab => {
          const selected = tab.tab_id === current?.tab.tab_id
          const actor = controller.agentIn(tab.tab_id)
          const agentName = actor ? (agentLine?.(actor)?.name ?? actor.display_label) : null
          const title = label(tab)
          const host = compactAddress(tab.url) || tab.url
          const selectThisTab = () => {
            onSelectTab(tab.tab_id)
            setOpen(false)
          }
          return <article className="phone-browser-page-row" key={tab.tab_id} data-phone-tab-tile={tab.tab_id} data-selected={selected || undefined}>
            <header className="phone-browser-tile-head" onClick={event => { if (!(event.target as Element).closest(".phone-browser-page-close")) selectThisTab() }}>
              <span className="phone-browser-url-icon" aria-hidden="true">
                {tab.loading ? <span className="kernel-browser-tab-loading-spinner" />
                  : headerAvailable && tab.favicon_png_base64
                  ? <img src={`data:image/png;base64,${tab.favicon_png_base64}`} width={15} height={15} alt="" />
                  : <IconWorld size={15} />}
              </span>
              <span className="phone-browser-page-meta">
                <span className="phone-browser-page-title">{title}</span>
                {agentName ? <small>{agentName}</small> : null}
              </span>
              <button type="button" className="phone-browser-page-close" aria-label={`Close tab ${title}`} onClick={() => closeTabTile(tab.tab_id)}>×</button>
            </header>
            <div className="phone-browser-tile-screen">
              <div className="phone-browser-tile-preview" inert aria-hidden="true">
                <span className="phone-browser-tile-fallback">
                  {headerAvailable && tab.favicon_png_base64
                    ? <img src={`data:image/png;base64,${tab.favicon_png_base64}`} width={28} height={28} alt="" />
                    : <IconWorld size={28} />}
                  <small>{agentName ? `${agentName} · ` : ""}{host}</small>
                </span>
                <div className="phone-browser-tile-surface" data-preview-tab={tab.tab_id} />
              </div>
              <button
                type="button"
                className="phone-browser-tile-open"
                data-tab-id={tab.tab_id}
                aria-current={selected ? "page" : undefined}
                aria-label={agentName ? `${title}, ${agentName}` : title}
                onClick={selectThisTab}
                onKeyDown={event => { if (event.key === "Delete" || event.key === "Backspace") { event.preventDefault(); closeTabTile(tab.tab_id) } }}
              />
            </div>
          </article>
        })}
      </div>
      <div className="phone-browser-sheet-footer">
        {chooseRoom && <button type="button" className="button-secondary" onClick={() => { setOpen(false); chooseRoom() }}>Rooms</button>}
        {typeof session === "function" ? session(() => setOpen(false)) : session}
      </div>
    </Overlay>}
  </>
}

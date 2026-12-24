// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useRef, useState, type ComponentProps, type MouseEvent, type ReactNode, type RefObject } from "react"
import { createPortal } from "react-dom"

import { useOnGlass } from "../../glass-mark.js"

// A press on a button takes the focus from the field, which closes the phone's own keyboard: the buttons would slide
// down between press and release, and the press would be lost. The field keeps the focus until the button has acted.
const keepKeyboardForPress = (event: MouseEvent<HTMLDialogElement>) => {
  if (event.currentTarget.dataset.phoneKbdOpen === "true" && (event.target as Element).closest("button")) event.preventDefault()
}

// A window's z-index cannot rise above a modal. Use the browser top layer and release it
// before unmount so the browser can restore focus to the interrupted window.
export const CallScreen = memo(function CallScreen(props: ComponentProps<"dialog">) {
  const ref = useRef<HTMLDialogElement>(null)
  useOnGlass("call")
  useLayoutEffect(() => {
    const dialog = ref.current!
    // Fixed positioning alone uses the layout viewport, which extends beyond
    // the visible screen when the user zooms, pans or raises the keyboard.
    const viewport = dialog.ownerDocument.defaultView?.visualViewport
    let lastLeft = ""
    let lastTop = ""
    let lastWidth = ""
    let lastHeight = ""
    const fit = () => {
      if (!viewport || dialog.ownerDocument.hidden) return
      const left = viewport.offsetLeft + "px"
      const top = viewport.offsetTop + "px"
      const width = viewport.width + "px"
      const height = viewport.height + "px"
      if (left !== lastLeft) { lastLeft = left; dialog.style.left = left }
      if (top !== lastTop) { lastTop = top; dialog.style.top = top }
      if (width !== lastWidth) { lastWidth = width; dialog.style.width = width }
      if (height !== lastHeight) { lastHeight = height; dialog.style.height = height }
    }
    const onVisibilityChange = () => {
      if (!dialog.ownerDocument.hidden) fit()
    }
    fit()
    dialog.showModal()
    // Focus the call itself: one Enter or Space on the first button would decline or end it.
    if (dialog.matches("[data-incoming-call-fullscreen], [data-agent-call-fullscreen]")) dialog.focus({ preventScroll: true })
    viewport?.addEventListener("resize", fit)
    viewport?.addEventListener("scroll", fit, { passive: true })
    dialog.ownerDocument.addEventListener("visibilitychange", onVisibilityChange)
    return () => {
      viewport?.removeEventListener("resize", fit)
      viewport?.removeEventListener("scroll", fit)
      dialog.ownerDocument.removeEventListener("visibilitychange", onVisibilityChange)
      dialog.close()
    }
  }, [])
  return <dialog tabIndex={-1} onMouseDown={keepKeyboardForPress} {...props} ref={ref} className={`call-layer ${props.className ?? ""}`} onCancel={event => event.preventDefault()} />
})

// A popover above a modal is still inert unless it belongs to that modal.
// Move the portal host, not the React subtree, to keep unsent guidance and controls intact.
function useTopLayerPopover(
  home: RefObject<HTMLDivElement | null>,
  panelRef: RefObject<HTMLDivElement | null>,
  host: HTMLDivElement,
  onPosition?: () => void,
) {
  useLayoutEffect(() => {
    const desktop = home.current!
    const panel = panelRef.current!
    const doc = desktop.ownerDocument
    const previous = doc.activeElement as HTMLElement | null
    const dialogs = new Set(doc.querySelectorAll<HTMLDialogElement>("dialog:modal"))
    const focused = previous?.closest<HTMLDialogElement>("dialog:modal")
    if (focused) {
      dialogs.delete(focused)
      dialogs.add(focused)
    }
    const position = () => {
      const parent = [...dialogs].at(-1) ?? desktop
      if (host.parentElement === parent) {
        onPosition?.()
        return
      }
      if (panel.isConnected) panel.hidePopover?.()
      // Page-level dialogs need the shell's theme and banner styles too.
      host.className = parent.closest(".terminal-os") ? "" : "terminal-os"
      host.style.display = "contents"
      parent.append(host)
      panel.showPopover?.()
      // Reparenting resets scroll without necessarily resizing the transcript.
      for (const log of panel.querySelectorAll<HTMLElement>("[data-call-transcript]")) log.scrollTop = log.scrollHeight
      onPosition?.()
    }
    position()
    // Opening order can differ from document order. Removing an open
    // dialog does not dispatch close, so also check for detached parents.
    const observer = new doc.defaultView!.MutationObserver(records => {
      let changed = false
      for (const record of records) {
        if (record.type !== "attributes" || !(record.target instanceof doc.defaultView!.HTMLDialogElement)) continue
        const had = dialogs.has(record.target)
        const isModal = record.target.matches(":modal")
        dialogs.delete(record.target)
        if (isModal) dialogs.add(record.target)
        if (had !== isModal || isModal) changed = true
      }
      if (dialogs.size === 0 && !changed) {
        if (host.parentElement !== desktop) position()
        return
      }
      let nextParent: Element = desktop
      for (const dialog of dialogs) {
        if (!dialog.isConnected) {
          dialogs.delete(dialog)
          changed = true
        } else {
          nextParent = dialog
        }
      }
      if (changed || host.parentElement !== nextParent) position()
    })
    observer.observe(doc.body, { subtree: true, childList: true, attributeFilter: ["open"] })
    return () => {
      observer.disconnect()
      if (panel.contains(doc.activeElement)) previous?.focus({ preventScroll: true })
      if (panel.isConnected) panel.hidePopover?.()
      host.remove()
    }
  }, [home, panelRef, host])
}

export const CallBanners = memo(function CallBanners({ children }: { readonly children: ReactNode }) {
  const home = useRef<HTMLDivElement>(null)
  const ref = useRef<HTMLDivElement>(null)
  const [host] = useState(() => document.createElement("div"))
  useTopLayerPopover(home, ref, host)
  return <>
    <div ref={home} style={{ display: "contents" }} />
    {createPortal(<div ref={ref} popover="manual" className="center-view incoming-call-banners" role="region" aria-label="Active calls" data-incoming-call-banners>{children}</div>, host)}
  </>
})

// Row 1275: reserves a dedicated shell grid strip above the Desk while mounting the interactive
// compact call bar in a top-layer manual popover so Mute, Speaker, Hang up, and Expand remain
// reachable above `.shell-overlay` and native modal dialogs without hiding Desk tiles.
export const CallDock = memo(function CallDock({ children }: { readonly children: ReactNode }) {
  const spacerRef = useRef<HTMLDivElement>(null)
  const home = useRef<HTMLDivElement>(null)
  const panelRef = useRef<HTMLDivElement>(null)
  const [host] = useState(() => document.createElement("div"))

  const syncGeometry = () => {
    const spacer = spacerRef.current
    const panel = panelRef.current
    if (!spacer || !panel || spacer.ownerDocument.hidden || spacer.closest("[hidden]")) return
    // Batch both geometry reads before mutating inline styles so CallDock never triggers read-write-read layout thrash (Row 1394).
    const rect = spacer.getBoundingClientRect()
    const panelRect = panel.getBoundingClientRect()
    if (rect.width > 0) {
      const top = `${rect.top}px`
      const left = `${rect.left}px`
      const width = `${rect.width}px`
      if (panel.style.top !== top) panel.style.top = top
      if (panel.style.left !== left) panel.style.left = left
      if (panel.style.width !== width) panel.style.width = width
      if (panel.style.right !== "auto") panel.style.right = "auto"
    }
    if (panelRect.height > 0) {
      const dockHeight = `${Math.ceil(panelRect.height)}px`
      if (spacer.style.minHeight !== dockHeight) spacer.style.minHeight = dockHeight
      const shellEl = spacer.closest<HTMLElement>(".shell")
      if (shellEl && shellEl.style.getPropertyValue("--call-dock-h") !== dockHeight) {
        shellEl.style.setProperty("--call-dock-h", dockHeight)
      }
    }
  }

  useTopLayerPopover(home, panelRef, host, syncGeometry)

  useLayoutEffect(() => {
    const spacer = spacerRef.current
    const panel = panelRef.current
    const win = spacer?.ownerDocument.defaultView
    if (!spacer || !panel || !win) return
    let rafId = 0
    const scheduleSync = () => {
      syncGeometry()
      if (rafId) win.cancelAnimationFrame?.(rafId)
      rafId = win.requestAnimationFrame?.(() => {
        rafId = 0
        syncGeometry()
      }) ?? 0
    }
    syncGeometry()
    const resizeObserver = win.ResizeObserver ? new win.ResizeObserver(syncGeometry) : null
    resizeObserver?.observe(spacer)
    resizeObserver?.observe(panel)
    const observedNotices = new Set<Element>()
    const shell = spacer.closest<HTMLElement>(".shell")
    const terminalOs = spacer.closest<HTMLElement>(".terminal-os")
    if (shell) shell.dataset.hasCallDock = "true"
    if (terminalOs) terminalOs.dataset.hasCallDock = "true"
    const syncNoticeObservers = () => {
      if (!shell || !resizeObserver) return
      const current = new Set<Element>(shell.querySelectorAll(":scope > .toast"))
      for (const el of observedNotices) {
        if (!current.has(el)) {
          resizeObserver.unobserve(el)
          observedNotices.delete(el)
        }
      }
      for (const el of current) {
        if (!observedNotices.has(el)) {
          resizeObserver.observe(el)
          observedNotices.add(el)
        }
      }
    }
    syncNoticeObservers()
    const shellObserver = shell ? new win.MutationObserver(() => {
      syncNoticeObservers()
      scheduleSync()
    }) : null
    if (shell && shellObserver) {
      shellObserver.observe(shell, { childList: true, attributes: true, attributeFilter: ["class", "style"] })
    }
    const onShellTransitionEnd = (event: Event) => {
      const target = event.target as Element | null
      if (target === shell || target?.parentElement === shell) syncGeometry()
    }
    shell?.addEventListener("transitionend", onShellTransitionEnd)
    win.addEventListener("resize", syncGeometry)
    return () => {
      if (shell) {
        delete shell.dataset.hasCallDock
        shell.style.removeProperty("--call-dock-h")
      }
      if (terminalOs) delete terminalOs.dataset.hasCallDock
      if (rafId) win.cancelAnimationFrame?.(rafId)
      resizeObserver?.disconnect()
      shellObserver?.disconnect()
      shell?.removeEventListener("transitionend", onShellTransitionEnd)
      win.removeEventListener("resize", syncGeometry)
    }
  }, [])

  return <>
    <div ref={spacerRef} className="person-call-dock" data-person-call-dock aria-hidden="true" />
    <div ref={home} style={{ display: "contents" }} />
    {createPortal(
      <div ref={panelRef} popover="manual" className="person-call-dock-layer" role="region" aria-label="Active call bar" data-person-call-dock-layer>
        {children}
      </div>,
      host,
    )}
  </>
})

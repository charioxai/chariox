// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../design-system/OpenArea.js"
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react"
import { createPortal } from "react-dom"
import { overlayParent } from "../notes/overlay-parent.js"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import type { Mirror2ContextMenuRequest } from "../kernel/browser-mirror2-types.js"

export type BrowserContextMenuRequest = Mirror2ContextMenuRequest

export type BrowserContextMenuActions = {
  readonly openTab?: (url: string) => void
  readonly back?: () => void
  readonly forward?: () => void
  readonly reload?: () => void
  readonly canGoBack?: boolean
  readonly canGoForward?: boolean
}

type ClipboardLike = {
  writeText?(text: string): Promise<void>
  readText?(): Promise<string>
}

const EDGE_MARGIN_PX = 8

export function clampMenuPosition(
  clientX: number,
  clientY: number,
  menuWidth: number,
  menuHeight: number,
  viewportWidth: number,
  viewportHeight: number,
): { left: number; top: number } {
  const maxLeft = Math.max(EDGE_MARGIN_PX, viewportWidth - menuWidth - EDGE_MARGIN_PX)
  const maxTop = Math.max(EDGE_MARGIN_PX, viewportHeight - menuHeight - EDGE_MARGIN_PX)
  return {
    left: Math.min(Math.max(EDGE_MARGIN_PX, clientX), maxLeft),
    top: Math.min(Math.max(EDGE_MARGIN_PX, clientY), maxTop),
  }
}

export const BrowserContextMenu = memo(function BrowserContextMenu({
  request,
  readOnly,
  actions,
  clipboard,
  dismissDocuments,
  onRestoreFocus,
  onCut,
  onPaste,
  onSelectAll,
  onError,
  onClose,
}: {
  readonly request: BrowserContextMenuRequest
  readonly readOnly: boolean
  readonly actions?: BrowserContextMenuActions
  readonly clipboard?: ClipboardLike
  readonly dismissDocuments?: readonly Document[]
  readonly onRestoreFocus?: () => void
  readonly onCut: () => void
  readonly onPaste: (text: string, targetNodeId?: string) => void
  readonly onSelectAll: (targetNodeId?: string) => void
  readonly onError?: (message: string) => void
  readonly onClose: () => void
}) {
  const menuRef = useRef<HTMLDivElement>(null)
  const previousFocusRef = useRef<HTMLElement | null>(null)
  const [position, setPosition] = useState(() => ({
    left: Math.max(EDGE_MARGIN_PX, request.clientX),
    top: Math.max(EDGE_MARGIN_PX, request.clientY),
  }))

  const restoreFocus = useCallback(() => {
    if (onRestoreFocus) {
      onRestoreFocus()
      return
    }
    const previous = previousFocusRef.current
    if (previous?.isConnected) previous.focus({ preventScroll: true })
  }, [onRestoreFocus])

  const dismiss = useCallback((shouldRestoreFocus: boolean) => {
    onClose()
    if (shouldRestoreFocus) restoreFocus()
  }, [onClose, restoreFocus])

  const hasLink = Boolean(request.linkUrl)
  const hasSelection = request.selectionText.length > 0
  const hasEditSection = (request.editable && hasSelection) || hasSelection || request.editable || request.canSelectAll
  const hasOpenTab = Boolean(actions?.openTab)
  const hasBack = Boolean(actions?.back)
  const hasForward = Boolean(actions?.forward)
  const hasReload = Boolean(actions?.reload)
  const hasNavSection = hasBack || hasForward || hasReload

  useLayoutEffect(() => {
    const el = menuRef.current
    if (!el) return
    const rect = el.getBoundingClientRect()
    const vw = window.innerWidth || 1024
    const vh = window.innerHeight || 768
    const next = clampMenuPosition(request.clientX, request.clientY, rect.width || 200, rect.height || 240, vw, vh)
    setPosition(prev => prev.left === next.left && prev.top === next.top ? prev : next)
  }, [request.clientX, request.clientY, hasLink, hasSelection, request.editable, request.canSelectAll, hasOpenTab, hasBack, hasForward, hasReload])

  useEffect(() => {
    const el = menuRef.current
    const active = document.activeElement
    if (active instanceof HTMLElement && (!el || !el.contains(active))) {
      previousFocusRef.current = active
    }
    if (el) excludeCaptureNode(el)
    const first = el?.querySelector<HTMLButtonElement>("[role=menuitem]:not(:disabled)")
    first?.focus({ preventScroll: true })
  }, [request])

  useEffect(() => {
    const onPointerDown = (event: Event) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) dismiss(false)
    }
    const onMirrorPointerDown = () => dismiss(false)
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape" || event.key === "Tab") {
        event.preventDefault()
        event.stopPropagation()
        dismiss(true)
      }
    }
    const onDismiss = () => dismiss(false)
    const onOuterScroll = (event: Event) => {
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) return
      dismiss(false)
    }
    document.addEventListener("pointerdown", onPointerDown, { capture: true, passive: true })
    document.addEventListener("mousedown", onPointerDown, { capture: true, passive: true })
    document.addEventListener("keydown", onKeyDown, true)
    document.addEventListener("wheel", onOuterScroll, { capture: true, passive: true })
    document.addEventListener("scroll", onOuterScroll, { capture: true, passive: true })
    window.addEventListener("blur", onDismiss)
    window.addEventListener("resize", onDismiss)
    const extraDocs = new Set<Document>()
    const extraShadows = new Set<ShadowRoot>()
    const collectSubtree = (root: Document | ShadowRoot, depth: number) => {
      if (depth > 64) return
      for (const el of Array.from(root.querySelectorAll("*"))) {
        const shadow = el.shadowRoot
        if (shadow && !extraShadows.has(shadow)) {
          extraShadows.add(shadow)
          collectSubtree(shadow, depth + 1)
        }
        if (el.localName === "iframe") {
          try { collect((el as HTMLIFrameElement).contentDocument, depth + 1) } catch { /* cross-origin iframe */ }
        }
      }
    }
    const collect = (doc: Document | null | undefined, depth = 0) => {
      if (!doc || doc === document || extraDocs.has(doc) || depth > 64) return
      extraDocs.add(doc)
      collectSubtree(doc, depth)
    }
    for (const doc of dismissDocuments ?? []) collect(doc)
    for (const doc of extraDocs) {
      doc.addEventListener("pointerdown", onMirrorPointerDown, { capture: true, passive: true })
      doc.addEventListener("mousedown", onMirrorPointerDown, { capture: true, passive: true })
      doc.addEventListener("keydown", onKeyDown, true)
      doc.addEventListener("wheel", onDismiss, { capture: true, passive: true })
      doc.addEventListener("scroll", onDismiss, { capture: true, passive: true })
    }
    for (const shadow of extraShadows) {
      shadow.addEventListener("scroll", onDismiss, { capture: true, passive: true })
    }
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      document.removeEventListener("mousedown", onPointerDown, true)
      document.removeEventListener("keydown", onKeyDown, true)
      document.removeEventListener("wheel", onOuterScroll, true)
      document.removeEventListener("scroll", onOuterScroll, true)
      window.removeEventListener("blur", onDismiss)
      window.removeEventListener("resize", onDismiss)
      for (const doc of extraDocs) {
        doc.removeEventListener("pointerdown", onMirrorPointerDown, true)
        doc.removeEventListener("mousedown", onMirrorPointerDown, true)
        doc.removeEventListener("keydown", onKeyDown, true)
        doc.removeEventListener("wheel", onDismiss, true)
        doc.removeEventListener("scroll", onDismiss, true)
      }
      for (const shadow of extraShadows) {
        shadow.removeEventListener("scroll", onDismiss, true)
      }
    }
  }, [dismiss, dismissDocuments])

  const handleKeyDown = useCallback((event: KeyboardEvent<HTMLDivElement>) => {
    const items = Array.from(menuRef.current?.querySelectorAll<HTMLElement>("[role=menuitem]:not(:disabled)") ?? [])
    if (!items.length) return
    const idx = items.indexOf(document.activeElement as HTMLElement)
    if (event.key === "ArrowDown") {
      event.preventDefault()
      items[idx < 0 ? 0 : (idx + 1) % items.length]?.focus()
    } else if (event.key === "ArrowUp") {
      event.preventDefault()
      items[idx < 0 ? items.length - 1 : (idx - 1 + items.length) % items.length]?.focus()
    } else if (event.key === "Home") {
      event.preventDefault()
      items[0]?.focus()
    } else if (event.key === "End") {
      event.preventDefault()
      items[items.length - 1]?.focus()
    } else if (!event.ctrlKey && !event.metaKey && !event.altKey && event.key.length === 1 && /\S/.test(event.key)) {
      const ch = event.key.toLowerCase()
      for (let step = 1; step <= items.length; step++) {
        const candidate = items[(idx + step) % items.length]!
        if (candidate.textContent?.trim().toLowerCase().startsWith(ch)) {
          event.preventDefault()
          candidate.focus()
          break
        }
      }
    }
  }, [])

  const clip = clipboard ?? (typeof navigator !== "undefined" ? navigator.clipboard : undefined)
  const copyText = async (text: string, label: string): Promise<boolean> => {
    if (!clip?.writeText) { onError?.(`Could not copy ${label}: clipboard is unavailable.`); return false }
    try {
      await clip.writeText(text)
      return true
    } catch {
      onError?.(`Could not copy ${label}: clipboard access was denied.`)
      return false
    }
  }

  const itemProps = {
    role: "menuitem" as const,
    tabIndex: -1,
    className: "ds-menu-item",
    onMouseDown: (event: { preventDefault(): void }) => event.preventDefault(),
  }

  // The menu leaves the Browser window (its frame is a size container under the shell's dock and sidebar) for the shell's
  // overlay layer, and sizes to its items: `.ds-menu`'s `min-width: 100%` of a fixed box is the whole viewport, which
  // pinned the menu to the left edge under the dock.
  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      aria-label="Page actions"
      className="ds-menu kernel-browser-context-menu"
      style={{ position: "fixed", left: `${position.left}px`, top: `${position.top}px`, zIndex: "var(--z-menu)", width: "max-content", minWidth: "calc(var(--px) * 160)", maxWidth: `calc(100vw - ${EDGE_MARGIN_PX * 2}px)` }}
      onKeyDown={handleKeyDown}
      onContextMenu={event => event.preventDefault()}
    >
      {hasLink ? (
        <>
          {actions?.openTab ? (
            <OpenArea
              {...itemProps}
              disabled={readOnly}
              onClick={() => {
                if (request.linkUrl) actions.openTab?.(request.linkUrl)
                dismiss(true)
              }}
            >
              Open link in new tab
            </OpenArea>
          ) : null}
          <OpenArea
            {...itemProps}
            onClick={() => {
              if (request.linkUrl) void copyText(request.linkUrl, "link address")
              dismiss(true)
            }}
          >
            Copy link address
          </OpenArea>
        </>
      ) : null}
      {hasLink && (hasEditSection || hasNavSection) ? <hr className="ds-menu-separator" role="separator" /> : null}
      {request.editable && hasSelection ? (
        <OpenArea
          {...itemProps}
          disabled={readOnly}
          onClick={() => {
            dismiss(true)
            void copyText(request.selectionText, "selection").then(ok => {
              if (ok) onCut()
            })
          }}
        >
          Cut
        </OpenArea>
      ) : null}
      {hasSelection ? (
        <OpenArea
          {...itemProps}
          onClick={() => {
            void copyText(request.selectionText, "selection")
            dismiss(true)
          }}
        >
          Copy
        </OpenArea>
      ) : null}
      {request.editable ? (
        <OpenArea
          {...itemProps}
          disabled={readOnly}
          onClick={() => {
            dismiss(true)
            if (!clip?.readText) { onError?.("Could not paste: clipboard read is unavailable. Use Ctrl+V or Cmd+V."); return }
            void clip.readText().then(
              text => { if (text) onPaste(text, request.targetNodeId) },
              () => { onError?.("Could not paste: clipboard access was denied. Use Ctrl+V or Cmd+V.") },
            )
          }}
        >
          Paste
        </OpenArea>
      ) : null}
      {request.canSelectAll ? (
        <OpenArea
          {...itemProps}
          onClick={() => {
            onSelectAll(request.targetNodeId)
            dismiss(true)
          }}
        >
          Select all
        </OpenArea>
      ) : null}
      {hasEditSection && hasNavSection ? <hr className="ds-menu-separator" role="separator" /> : null}
      {actions?.back ? (
        <OpenArea
          {...itemProps}
          disabled={readOnly || !actions.canGoBack}
          onClick={() => {
            actions.back?.()
            dismiss(true)
          }}
        >
          Back
        </OpenArea>
      ) : null}
      {actions?.forward ? (
        <OpenArea
          {...itemProps}
          disabled={readOnly || !actions.canGoForward}
          onClick={() => {
            actions.forward?.()
            dismiss(true)
          }}
        >
          Forward
        </OpenArea>
      ) : null}
      {actions?.reload ? (
        <OpenArea
          {...itemProps}
          disabled={readOnly}
          onClick={() => {
            actions.reload?.()
            dismiss(true)
          }}
        >
          Reload
        </OpenArea>
      ) : null}
    </div>,
    overlayParent(document, document.querySelector<HTMLElement>(".shell")),
  )
})

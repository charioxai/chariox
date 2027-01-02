// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Version mismatch notice rendered inside the top bar or phone header when UiSurface detects an older page or machine.
import { useContext, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react"
import { createPortal } from "react-dom"
import type { ReloadNoticeProps } from "./data/ui-surface.js"
import { OpenSoftwareUpdateContext } from "./open-surface-contexts.js"
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { NOTICE_TICK_MS, noticeInSight, noticeReadingTime } from "./notice-timing.js"
import { useCompact } from "./use-compact.js"

function findReloadNoticeHost(shell: HTMLElement | null, compact: boolean): HTMLElement | null {
  if (!shell) return null
  if (compact) {
    return shell.querySelector<HTMLElement>(".phone-controls")
      ?? shell.querySelector<HTMLElement>(".phone-bar")
      ?? shell.querySelector<HTMLElement>(".system-bar > .system-bar-notice-slot")
  }
  return shell.querySelector<HTMLElement>(".system-bar > .system-bar-notice-slot")
    ?? shell.querySelector<HTMLElement>(".phone-controls")
    ?? shell.querySelector<HTMLElement>(".phone-bar")
}

function measurePhoneNoticeInsets(host: HTMLElement): { readonly left: number; readonly right: number } | null {
  const hostRect = host.getBoundingClientRect()
  if (hostRect.width <= 0) return null
  if (host.classList.contains("phone-controls")) {
    let left = 0
    for (const child of host.children) {
      if (!(child instanceof HTMLElement)) continue
      if (child.classList.contains("phone-menu-trigger") || child.classList.contains("phone-fold-trigger") || child.classList.contains("phone-more-trigger")) {
        const rect = child.getBoundingClientRect()
        if (rect.width > 0) left = Math.max(left, Math.ceil(rect.right - hostRect.left) + 2)
      }
    }
    let right = 0
    const rightMore = host.querySelector<HTMLElement>(".phone-status-group > .phone-more-trigger")
    if (rightMore) {
      const rect = rightMore.getBoundingClientRect()
      if (rect.width > 0) right = Math.max(right, Math.ceil(hostRect.right - rect.left) + 2)
    }
    return { left, right }
  }
  if (host.classList.contains("phone-bar")) {
    let right = 8
    const more = host.querySelector<HTMLElement>("[data-phone-local='desk-more']")
    if (more) {
      const rect = more.getBoundingClientRect()
      if (rect.width > 0) right = Math.max(right, Math.ceil(hostRect.right - rect.left) + 4)
    }
    return { left: 8, right }
  }
  return null
}

export function ReloadNotice({ kernelId, name, count, older, canUpdateInSoftwareUpdate = true, onReload, onDismiss }: ReloadNoticeProps) {
  const openUpdate = useContext(OpenSoftwareUpdateContext)
  const compact = useCompact()
  const anchorRef = useRef<HTMLSpanElement>(null)
  const ref = useRef<HTMLDivElement>(null)
  const [portalTarget, setPortalTarget] = useState<HTMLElement | null>(null)
  const [phoneInsets, setPhoneInsets] = useState<{ readonly left: number; readonly right: number } | null>(null)
  const [held, setHeld] = useState(false)
  const showUpdateButton = older === "machine" && canUpdateInSoftwareUpdate && Boolean(openUpdate)
  let messageText: string
  let splitPrefix = ""
  let splitName: string | null = null
  let splitTail = ""
  if (older === "machine") {
    if (showUpdateButton) {
      if (compact) {
        if (count > 1) {
          messageText = `${count} older machines`
        } else {
          messageText = `${name} needs an update`
          splitName = name
          splitTail = " needs an update"
        }
      } else if (count > 1) {
        messageText = `Update ${count} machines so agents can open Apps here.`
      } else {
        messageText = `Update ${name} so agents can open Apps here.`
        splitPrefix = "Update "
        splitName = name
        splitTail = " so agents can open Apps here."
      }
    } else if (compact) {
      if (count > 1) {
        messageText = `${count} machines need an update`
      } else {
        messageText = `${name} needs an update`
        splitName = name
        splitTail = " needs an update"
      }
    } else if (count > 1) {
      messageText = `${count} machines need an update, and can't be updated from here.`
    } else {
      messageText = `${name} needs an update, and can't be updated from here.`
      splitName = name
      splitTail = " needs an update, and can't be updated from here."
    }
  } else if (older === "page") {
    if (compact) {
      messageText = "This page needs a reload"
    } else if (count > 1) {
      messageText = `This page is older than ${count} machines. Reload so agents can open Apps here.`
    } else {
      messageText = `This page is older than ${name}. Reload so agents can open Apps here.`
      splitPrefix = "This page is older than "
      splitName = name
      splitTail = ". Reload so agents can open Apps here."
    }
  } else if (compact) {
    if (count > 1) {
      messageText = `${count} machines run another version`
    } else {
      messageText = `${name} runs another version`
      splitName = name
      splitTail = " runs another version"
    }
  } else if (count > 1) {
    messageText = `This page and ${count} machines run different versions, so agents can't open Apps here.`
  } else {
    messageText = `This page and ${name} run different versions, so agents can't open Apps here.`
    splitPrefix = "This page and "
    splitName = name
    splitTail = " run different versions, so agents can't open Apps here."
  }
  const dismissRef = useRef(onDismiss)
  dismissRef.current = onDismiss
  const remainingRef = useRef<number | null>(null)
  if (remainingRef.current === null) remainingRef.current = noticeReadingTime(messageText)
  useLayoutEffect(() => {
    const shell = anchorRef.current?.closest<HTMLElement>(".shell") ?? null
    if (!shell) return
    const syncHost = () => {
      const next = findReloadNoticeHost(shell, compact)
      setPortalTarget(current => (current === next ? current : next))
    }
    syncHost()
    const Observer = shell.ownerDocument.defaultView?.MutationObserver
    if (typeof Observer !== "function") return
    const observer = new Observer(syncHost)
    observer.observe(shell, { childList: true, subtree: true })
    return () => observer.disconnect()
  }, [compact])
  useLayoutEffect(() => {
    if (!portalTarget) {
      setPhoneInsets(null)
      return
    }
    const header = portalTarget.closest<HTMLElement>(".system-bar, .phone-controls, .phone-bar")
    if (header) header.dataset.reloadNotice = "true"
    const syncInsets = () => {
      const next = measurePhoneNoticeInsets(portalTarget)
      setPhoneInsets(current => (
        current?.left === next?.left && current?.right === next?.right ? current : next
      ))
    }
    syncInsets()
    const view = portalTarget.ownerDocument.defaultView
    const ro = typeof view?.ResizeObserver === "function" ? new view.ResizeObserver(syncInsets) : null
    ro?.observe(portalTarget)
    const mo = typeof view?.MutationObserver === "function" ? new view.MutationObserver(syncInsets) : null
    mo?.observe(portalTarget, { childList: true, attributes: true, attributeFilter: ["data-folded", "data-has-menu-trigger"] })
    return () => {
      ro?.disconnect()
      mo?.disconnect()
      if (header) delete header.dataset.reloadNotice
    }
  }, [portalTarget])
  useEffect(() => {
    if (held) return
    const timer = setInterval(() => {
      if (!noticeInSight(ref.current)) return
      const left = (remainingRef.current ?? 0) - NOTICE_TICK_MS
      remainingRef.current = left
      if (left > 0) return
      clearInterval(timer)
      dismissRef.current()
    }, NOTICE_TICK_MS)
    return () => clearInterval(timer)
  }, [held])
  const noticeStyle = phoneInsets
    ? ({ "--reload-notice-left": `${phoneInsets.left}px`, "--reload-notice-right": `${phoneInsets.right}px` } as CSSProperties)
    : undefined
  const noticeNode = (
    <div
      ref={ref}
      className="reload-notice"
      role="status"
      data-reload-notice="true"
      style={noticeStyle}
      onPointerEnter={() => setHeld(true)}
      onPointerLeave={() => setHeld(false)}
      onFocus={() => setHeld(true)}
      onBlur={() => setHeld(false)}
    >
      {splitName !== null ? (
        <span className="reload-notice-message reload-notice-split">
          {splitPrefix ? <span className="reload-notice-prefix">{splitPrefix}</span> : null}
          <span className="reload-notice-name">{splitName}</span>
          {splitTail ? <span className="reload-notice-tail">{splitTail}</span> : null}
        </span>
      ) : (
        <span className="reload-notice-message">{messageText}</span>
      )}
      <span className="reload-notice-actions">
        {showUpdateButton && openUpdate
          ? <ActionControl action="settings.open"><OpenArea className="window-tab-action" data-action="settings.open" onClick={() => openUpdate(kernelId)}>{compact ? "Update" : "Software Update"}</OpenArea></ActionControl>
          : null}
        {older === "page"
          ? <ActionControl action="shell.reload"><OpenArea className="window-tab-action" data-action="shell.reload" onClick={onReload}>Reload</OpenArea></ActionControl>
          : null}
        {onDismiss ? <ActionControl action="notice.dismiss"><ToolbarButton className="window-tab-action" label="Dismiss notification" onClick={onDismiss}><Icon name="close" /></ToolbarButton></ActionControl> : null}
      </span>
    </div>
  )
  return (
    <>
      <span ref={anchorRef} hidden />
      {portalTarget ? createPortal(noticeNode, portalTarget) : noticeNode}
    </>
  )
}

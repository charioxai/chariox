// SPDX-License-Identifier: AGPL-3.0-only
// Shell-level toast and delete-Undo subscriptions isolated from the root shell component.
import { memo, useContext, useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react"
import { createPortal } from "react-dom"
import { agentsOfRoom, createStore, type Navigator } from "@chariox/terminal-domain"
import type { ReloadNoticeProps } from "./data/ui-surface.js"
import type { DownloadAnnouncement } from "./download-announcement.js"
import type { ShellNotice } from "./shell-notice.js"
import { OpenSoftwareUpdateContext } from "./open-surface-contexts.js"
import { ActionControl } from "./action-control.js"
import { FloatingUndoToast } from "./floating-undo-toast.js"
import { Icon } from "./icon.js"
import { useMessagePlace } from "./message-place.js"
import { NOTICE_TICK_MS, Toast, noticeInSight, noticeReadingTime } from "./toast.js"
import { useCompact } from "./use-compact.js"
import { useStore } from "./use-store.js"

const emptyAgentDeletes = createStore<ReturnType<Navigator["prompts"]["pendingDeletes"]["get"]>>([])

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
          messageText = `${count} machines need an update`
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
          ? <ActionControl action="settings.open"><button type="button" className="window-tab-action" data-action="settings.open" onClick={() => openUpdate(kernelId)}>{compact ? "Update" : "Software Update"}</button></ActionControl>
          : null}
        {older === "page"
          ? <ActionControl action="shell.reload"><button type="button" className="window-tab-action" data-action="shell.reload" onClick={onReload}>Reload</button></ActionControl>
          : null}
        {onDismiss ? <ActionControl action="notice.dismiss"><button type="button" className="window-tab-action" aria-label="Dismiss notification" onClick={onDismiss}><Icon name="close" /></button></ActionControl> : null}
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

export interface ShellToastsProps {
  readonly host: HTMLElement
  readonly navigator: Navigator
  readonly download: DownloadAnnouncement | undefined
  readonly onDismissDownload: (key: string) => void
  readonly shellNotice: ShellNotice | undefined
  readonly onDismissShellNotice: () => void
  readonly announcement: { readonly message: string; readonly sequence: number } | null
  readonly onDismissAnnouncement: () => void
}

export const ShellToasts = memo(function ShellToasts({
  host,
  navigator,
  download,
  onDismissDownload,
  shellNotice,
  onDismissShellNotice,
  announcement,
  onDismissAnnouncement,
}: ShellToastsProps) {
  // Room refusals and pending Room deletes lie over the windows in a free place (message-place.ts); pending agent deletes float in a ds-toast
  // overlay above the bottom controls so deleting an agent never shifts the desktop/phone window or squeezes .room-panel.
  const roomNotice = useStore(navigator.roomNotice)
  const roomDeletes = useStore(navigator.pendingRoomDeletes)
  const agentDeletes = useStore(navigator.prompts?.pendingDeletes ?? emptyAgentDeletes)
  const notice = announcement?.message ?? roomNotice ?? null
  const latestRoomDelete = roomDeletes.at(-1) ?? null
  const latestAgentDelete = agentDeletes.filter(entry => !entry.sent).at(-1) ?? null
  const deletedAgentName = latestAgentDelete
    ? (navigator.agents
      ? agentsOfRoom(navigator.agents.get(), latestAgentDelete.agent.kernelId, latestAgentDelete.agent.sessionId)
        .find(agent => agent.id === latestAgentDelete.agent.agentId)?.name
      : undefined) ?? "Agent"
    : null
  const hasRoomDeletes = latestRoomDelete !== null
  useLayoutEffect(() => {
    const shell = [...host.children].find(el => el.classList.contains("shell")) as HTMLElement | undefined
    if (!shell) return
    if (hasRoomDeletes) {
      shell.dataset.hasToast = "true"
      return () => {
        if (![...shell.children].some(child => child.classList.contains("toast"))) delete shell.dataset.hasToast
      }
    }
    if (![...shell.children].some(child => child.classList.contains("toast"))) delete shell.dataset.hasToast
  }, [host, hasRoomDeletes])

  return (
    <>
      {!hasRoomDeletes ? (
        <Toast
          key={download?.key ?? shellNotice?.id ?? (announcement ? `announcement-${announcement.sequence}` : notice)}
          message={download?.name ?? shellNotice?.message ?? notice}
          download={download}
          onDismiss={
            download
              ? () => onDismissDownload(download.key)
              : shellNotice
                ? onDismissShellNotice
                : announcement
                  ? onDismissAnnouncement
                  : roomNotice
                    ? () => navigator.roomNotice.update(() => null)
                    : undefined
          }
        />
      ) : null}
      {latestRoomDelete ? (
        <RoomDeleted key={`${latestRoomDelete.kernelId}\n${latestRoomDelete.roomId}`} roomId={latestRoomDelete.roomId} title={latestRoomDelete.title} undo={() => navigator.undoRoomDelete(latestRoomDelete.kernelId, latestRoomDelete.roomId)} />
      ) : null}
      {latestAgentDelete ? (
        <FloatingUndoToast
          host={host}
          toastKey={`${latestAgentDelete.agent.kernelId}/${latestAgentDelete.agent.sessionId}/${latestAgentDelete.agent.agentId}`}
          undoId={latestAgentDelete.agent.agentId}
          message={`${deletedAgentName} deleted`}
          action="agent.undo_delete"
          buttonAction="undo-delete"
          onUndo={() => navigator.prompts.undoDelete(latestAgentDelete.agent)}
        />
      ) : null}
    </>
  )
})

function RoomDeleted({ roomId, title, undo }: { readonly roomId: string; readonly title: string; readonly undo: () => void }) {
  const ref = useRef<HTMLDivElement>(null)
  useMessagePlace(ref, true)
  return <div ref={ref} className="toast" role="status" data-undo-room-delete={roomId}>
    <span>{`${title} deleted`}</span>
    <ActionControl action="room.undo_delete"><button type="button" className="window-tab-action" data-action="undo-room-delete" onClick={undo}>Undo</button></ActionControl>
  </div>
}

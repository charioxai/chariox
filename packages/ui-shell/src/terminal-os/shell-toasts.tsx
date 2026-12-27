// SPDX-License-Identifier: AGPL-3.0-only
// Shell-level toast and delete-Undo subscriptions isolated from the root shell component.
import { memo, useLayoutEffect, useRef, useState, type FocusEventHandler } from "react"
import { agentsOfRoom, createStore, type Navigator } from "@chariox/terminal-domain"
import type { DownloadAnnouncement } from "./download-announcement.js"
import type { ShellNotice } from "./shell-notice.js"
import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { useMessagePlace } from "./message-place.js"
import { Toast } from "./toast.js"
import { useStore } from "./use-store.js"

const emptyAgentDeletes = createStore<ReturnType<Navigator["prompts"]["pendingDeletes"]["get"]>>([])

function floatingUndoBottom(doc: Document): string | undefined {
  const view = doc.defaultView
  if (!view) return undefined
  let highestTop = view.innerHeight
  for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) {
    const box = el.getBoundingClientRect()
    if (box.height > 0 && box.width > 0 && box.top < highestTop && box.top > view.innerHeight * 0.4) {
      highestTop = box.top
    }
  }
  const clearance = Math.max(0, Math.ceil(view.innerHeight - highestTop))
  return clearance > 0 ? `calc(${clearance}px + var(--density-gap))` : undefined
}

export interface FloatingUndoToastProps {
  readonly host: HTMLElement
  readonly toastKey: string
  readonly undoId: string
  readonly message: string
  readonly action: ShellUiActionName
  readonly buttonAction: string
  readonly buttonAriaLabel?: string
  readonly onUndo: () => void
  readonly onPointerEnter?: () => void
  readonly onPointerLeave?: () => void
  readonly onFocus?: FocusEventHandler<HTMLDivElement>
  readonly onBlur?: FocusEventHandler<HTMLDivElement>
}

/** Shared floating Undo toast overlay used across delete/remove actions so Undo never shifts or shrinks a list. */
export const FloatingUndoToast = memo(function FloatingUndoToast({
  host,
  toastKey,
  undoId,
  message,
  action,
  buttonAction,
  buttonAriaLabel,
  onUndo,
  onPointerEnter,
  onPointerLeave,
  onFocus,
  onBlur,
}: FloatingUndoToastProps) {
  const [undoBottom, setUndoBottom] = useState<string | undefined>(undefined)
  useLayoutEffect(() => {
    const doc = host.ownerDocument
    const update = () => setUndoBottom(floatingUndoBottom(doc))
    update()
    const view = doc.defaultView
    if (!view) return
    const ResizeObs = view.ResizeObserver
    const observer = ResizeObs ? new ResizeObs(update) : null
    if (observer) {
      for (const el of doc.querySelectorAll<HTMLElement>(".prompt-bar, .room-window-footer")) observer.observe(el)
    }
    view.addEventListener("resize", update)
    return () => {
      observer?.disconnect()
      view.removeEventListener("resize", update)
    }
  }, [host, toastKey])

  return (
    <div
      className="ds-toast-region"
      style={undoBottom ? { bottom: undoBottom } : undefined}
      onKeyDown={event => event.stopPropagation()}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave}
      onFocus={onFocus}
      onBlur={onBlur}
    >
      <div key={toastKey} className="ds-toast" role="status" data-undo-delete={undoId}>
        <span className="ds-toast-message">{message}</span>
        <ActionControl action={action}>
          <button
            type="button"
            className="window-tab-action"
            data-action={buttonAction}
            aria-label={buttonAriaLabel}
            onClick={onUndo}
          >
            Undo
          </button>
        </ActionControl>
      </div>
    </div>
  )
})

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

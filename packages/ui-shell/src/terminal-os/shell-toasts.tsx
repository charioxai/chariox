// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shell-level toast and delete-Undo subscriptions isolated from the root shell component.
import { memo, useLayoutEffect, useRef } from "react"
import { agentsOfRoom, createStore, type Navigator } from "@chariox/terminal-domain"
import type { ReloadNoticeProps } from "./data/ui-surface.js"
import type { DownloadAnnouncement } from "./download-announcement.js"
import type { ShellNotice } from "./shell-notice.js"
import { ActionControl } from "./action-control.js"
import { FloatingUndoToast } from "./floating-undo-toast.js"
import { Icon } from "./icon.js"
import { useMessagePlace } from "./message-place.js"
import { Toast } from "./toast.js"
import { useStore } from "./use-store.js"

const emptyAgentDeletes = createStore<ReturnType<Navigator["prompts"]["pendingDeletes"]["get"]>>([])

export function ReloadNotice({ names, onReload, onDismiss }: ReloadNoticeProps) {
  const ref = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    const shell = ref.current?.parentElement
    if (!shell || !shell.classList.contains("shell")) return
    shell.dataset.reloadNotice = "true"
    return () => { delete shell.dataset.reloadNotice }
  }, [])
  return (
    <div ref={ref} className="reload-notice" role="status" data-reload-notice="true">
      <span>{`This page and ${names} are on different versions. Reload the page so agents can open Apps here.`}</span>
      <span className="reload-notice-actions">
        <ActionControl action="shell.reload"><button type="button" className="window-tab-action" data-action="shell.reload" onClick={onReload}>Reload</button></ActionControl>
        {onDismiss ? <ActionControl action="notice.dismiss"><button type="button" className="window-tab-action" aria-label="Dismiss notification" onClick={onDismiss}><Icon name="close" /></button></ActionControl> : null}
      </span>
    </div>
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

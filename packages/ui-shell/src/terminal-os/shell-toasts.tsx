// SPDX-License-Identifier: AGPL-3.0-only
// Shell-level toast and Room-delete Undo subscriptions isolated from the root shell component.
import { memo, useLayoutEffect } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import type { DownloadAnnouncement } from "./download-announcement.js"
import type { ShellNotice } from "./shell-notice.js"
import { ActionControl } from "./action-control.js"
import { Toast } from "./toast.js"
import { useStore } from "./use-store.js"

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
  // A Room change the kernel refused is said here; a Room delete in its Undo time offers Undo here, since its window is gone.
  const roomNotice = useStore(navigator.roomNotice)
  const roomDeletes = useStore(navigator.pendingRoomDeletes)
  const notice = announcement?.message ?? roomNotice ?? null
  const hasRoomDeletes = roomDeletes.length > 0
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
      {roomDeletes.map(row => (
        <div key={`${row.kernelId}\n${row.roomId}`} className="toast" role="status" data-undo-room-delete={row.roomId}>
          <span>{`${row.title} deleted`}</span>
          <ActionControl action="room.undo_delete"><button type="button" className="window-tab-action" data-action="undo-room-delete" onClick={() => navigator.undoRoomDelete(row.kernelId, row.roomId)}>Undo</button></ActionControl>
        </div>
      ))}
    </>
  )
})

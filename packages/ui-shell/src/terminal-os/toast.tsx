// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmations use the shell's notice. Failed background actions are logged elsewhere.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import type { DownloadAnnouncement } from "./download-announcement.js"
import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { Icon } from "./icon.js"
import { useMessagePlace } from "./message-place.js"
import { NOTICE_TICK_MS, noticeInSight, noticeReadingTime } from "./notice-timing.js"

export { NOTICE_TICK_MS, noticeInSight, noticeReadingTime }
const readingTime = noticeReadingTime
const COUNT_MS = NOTICE_TICK_MS
const inSight = noticeInSight

export interface ToastAction {
  readonly label: string
  readonly onClick: () => void
  readonly actionId?: ShellUiActionName
}

export const Toast = memo(function Toast({ message, onDismiss, download, action, persistent = false }: { readonly message: string | null; readonly onDismiss?: () => void; readonly download?: DownloadAnnouncement | undefined; readonly action?: ToastAction | undefined; readonly persistent?: boolean | undefined }) {
  const [dismissed, setDismissed] = useState<string | null>(null)
  const toastRef = useRef<HTMLDivElement>(null)
  const visible = Boolean(message && dismissed !== message)
  useLayoutEffect(() => {
    const el = toastRef.current
    const shell = el?.parentElement
    if (!visible || !shell || !shell.classList.contains("shell")) return
    shell.dataset.hasToast = "true"
    return () => {
      const hasOther = [...shell.children].some(child => child !== el && child.classList.contains("toast"))
      if (!hasOther) delete shell.dataset.hasToast
    }
  }, [visible])
  useMessagePlace(toastRef, visible)
  const [held, setHeld] = useState(false)
  const dismiss = useRef(() => {})
  dismiss.current = () => { setDismissed(message); onDismiss?.() }
  useEffect(() => {
    if (!visible || held || !message || persistent) return
    let left = readingTime(message)
    const timer = setInterval(() => {
      if (!inSight(toastRef.current) || (left -= COUNT_MS) > 0) return
      clearInterval(timer); dismiss.current()
    }, COUNT_MS)
    return () => clearInterval(timer)
  }, [visible, held, message, persistent])
  if (!visible) return null
  return <div ref={toastRef} className={download ? "toast toast-download" : "toast"} role="status" onPointerEnter={() => setHeld(true)} onPointerLeave={() => setHeld(false)} onFocus={() => setHeld(true)} onBlur={() => setHeld(false)}>
    <span>{message}</span>
    {action ? <ActionControl action={action.actionId ?? "shell.reload"}><ToolbarButton className="window-tab-action" label={action.label} data-action={action.actionId ?? "shell.reload"} onClick={action.onClick}>{action.label}</ToolbarButton></ActionControl> : null}
    {download ? <ActionControl action="notice.download"><ToolbarButton className="window-tab-action" label="Show in folder" title="Show in folder" onClick={download.reveal}><Icon name="folder" /></ToolbarButton></ActionControl> : null}
    {download?.open ? <ActionControl action="notice.download"><ToolbarButton className="window-tab-action toast-open" label="Open" onClick={download.open}>Open</ToolbarButton></ActionControl> : null}
    <ActionControl action="notice.dismiss"><ToolbarButton className="window-tab-action" label="Dismiss notification" onClick={() => dismiss.current()}><Icon name="close" /></ToolbarButton></ActionControl>
  </div>
})

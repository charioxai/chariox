// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmations use the shell's notice. Failed background actions are logged elsewhere.
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import type { DownloadAnnouncement } from "./download-announcement.js"
import { ActionControl } from "./action-control.js"
import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"
import { Icon } from "./icon.js"
import { useMessagePlace } from "./message-place.js"

/** Time to read a message before it closes by itself. A pointer or the keyboard on it holds it open; time in which nobody can see it does not count. */
export const noticeReadingTime = (message: string): number => 6000 + message.length * 50
export const NOTICE_TICK_MS = 500
const readingTime = noticeReadingTime
const COUNT_MS = NOTICE_TICK_MS

/** Whether the message is in sight: the page is shown, and no panel, call or lock screen lies over the message. */
export function noticeInSight(message: HTMLElement | null): boolean {
  const doc = message?.ownerDocument
  if (!message || !doc || doc.visibilityState === "hidden") return false
  if (!doc.elementFromPoint) return true
  const { left, top, width, height } = message.getBoundingClientRect(), on = doc.elementFromPoint(left + width / 2, top + height / 2)
  return on !== null && message.contains(on)
}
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
    {action ? <ActionControl action={action.actionId ?? "shell.reload"}><button type="button" className="window-tab-action" data-action={action.actionId ?? "shell.reload"} onClick={action.onClick}>{action.label}</button></ActionControl> : null}
    {download ? <ActionControl action="notice.download"><button type="button" className="window-tab-action" aria-label="Show in folder" title="Show in folder" onClick={download.reveal}><Icon name="folder" /></button></ActionControl> : null}
    {download?.open ? <ActionControl action="notice.download"><button type="button" className="window-tab-action toast-open" onClick={download.open}>Open</button></ActionControl> : null}
    <ActionControl action="notice.dismiss"><button type="button" className="window-tab-action" aria-label="Dismiss notification" onClick={() => dismiss.current()}><Icon name="close" /></button></ActionControl>
  </div>
})

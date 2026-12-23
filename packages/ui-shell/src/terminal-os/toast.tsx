// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmations use the shell's notice. Failed background actions are logged elsewhere.
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react"
import type { DownloadAnnouncement } from "./download-announcement.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { useMessagePlace } from "./message-place.js"

/** Time to read a message before it closes by itself. A pointer or the keyboard on it holds it open. */
const readingTime = (message: string): number => 6000 + message.length * 50

export const Toast = memo(function Toast({ message, onDismiss, download }: { readonly message: string | null; readonly onDismiss?: () => void; readonly download?: DownloadAnnouncement | undefined }) {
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
    if (!visible || held || !message) return
    const timer = setTimeout(() => dismiss.current(), readingTime(message))
    return () => clearTimeout(timer)
  }, [visible, held, message])
  if (!visible) return null
  return <div ref={toastRef} className={download ? "toast toast-download" : "toast"} role="status" onPointerEnter={() => setHeld(true)} onPointerLeave={() => setHeld(false)} onFocus={() => setHeld(true)} onBlur={() => setHeld(false)}>
    <span>{message}</span>
    {download ? <ActionControl action="notice.download"><button type="button" className="window-tab-action" aria-label="Show in folder" title="Show in folder" onClick={download.reveal}><Icon name="folder" /></button></ActionControl> : null}
    {download?.open ? <ActionControl action="notice.download"><button type="button" className="window-tab-action toast-open" onClick={download.open}>Open</button></ActionControl> : null}
    <ActionControl action="notice.dismiss"><button type="button" className="window-tab-action" aria-label="Dismiss notification" onClick={() => dismiss.current()}><Icon name="close" /></button></ActionControl>
  </div>
})

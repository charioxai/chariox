// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Confirmations use the shell's notice. Failed background actions are logged elsewhere.
import { memo, useLayoutEffect, useRef, useState } from "react"
import type { DownloadAnnouncement } from "./download-announcement.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"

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
  if (!visible) return null
  return <div ref={toastRef} className={download ? "toast toast-download" : "toast"} role="status">
    <span>{message}</span>
    {download ? <ActionControl action="notice.download"><button type="button" className="window-tab-action" aria-label="Show in folder" title="Show in folder" onClick={download.reveal}><Icon name="folder" /></button></ActionControl> : null}
    {download?.open ? <ActionControl action="notice.download"><button type="button" className="window-tab-action toast-open" onClick={download.open}>Open</button></ActionControl> : null}
    <ActionControl action="notice.dismiss"><button type="button" className="window-tab-action" aria-label="Dismiss notification" onClick={() => { setDismissed(message); onDismiss?.() }}><Icon name="close" /></button></ActionControl>
  </div>
})

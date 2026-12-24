// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center in its window: drawn at once when its chunk is loaded, its loading mark until then, and a chunk that failed to load says so there with Retry, while the shell around it stays.
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useRef, useState, type ComponentProps } from "react"
import { ActionControl } from "../action-control.js"
import { LoadingMark } from "../loading-mark.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import { reportUiError } from "../ui-error.js"
import { loadNotificationCenter, readyNotificationCenter } from "./notification-center-chunk.js"
import type { NotificationCenterWindow } from "./notification-center-window.js"

export const NotificationCenterView = memo(function NotificationCenterView(props: ComponentProps<typeof NotificationCenterWindow>) {
  const [center, setCenter] = useState(readyNotificationCenter)
  const [failed, setFailed] = useState(false)
  const failedRef = useRef<HTMLDivElement>(null)
  useEffect(() => {
    if (center || failed) return
    let current = true
    loadNotificationCenter().then(
      loaded => { if (current) setCenter(loaded) },
      error => { reportUiError("notification-center.load", error); if (current) setFailed(true) },
    )
    return () => { current = false }
  }, [center, failed])
  useEffect(() => {
    const el = failedRef.current
    if (!failed || !el) return
    const on = (event: Event) => {
      const env = (event as CustomEvent<{ readonly command?: { readonly kind?: string; readonly retry?: boolean }; handled?: boolean; detail?: Record<string, unknown> }>).detail
      if (env?.command?.kind === "notificationsView" && env.command.retry) { env.handled = true; env.detail = { retried: true }; setFailed(false) }
    }
    el.addEventListener("chariox-settings-command", on)
    return () => el.removeEventListener("chariox-settings-command", on)
  }, [failed])
  if (center) return <center.NotificationCenterWindow {...props} />
  if (failed) return <div ref={failedRef} className="placeholder-view" role="alert" data-notification-center-load="failed" {...cachedViewMarks("notifications", true)}><p>The Notification center did not load.</p><ActionControl action="notifications.view"><ActionButton kind="inverted" data-action="retry-notification-center" onClick={() => setFailed(false)}>Retry</ActionButton></ActionControl></div>
  return <LoadingMark {...cachedViewMarks("notifications", false)} />
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Notification center in its window: drawn at once when its chunk is loaded, its loading mark until then, and a chunk that failed to load says so there with Retry, while the shell around it stays.
import { useEffect, useState, type ComponentProps } from "react"
import { LoadingMark } from "../loading-mark.js"
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import { reportUiError } from "../ui-error.js"
import { loadNotificationCenter, readyNotificationCenter } from "./notification-center-chunk.js"
import type { NotificationCenterWindow } from "./notification-center-window.js"

export function NotificationCenterView(props: ComponentProps<typeof NotificationCenterWindow>) {
  const [center, setCenter] = useState(readyNotificationCenter)
  const [failed, setFailed] = useState(false)
  useEffect(() => {
    if (center || failed) return
    let current = true
    loadNotificationCenter().then(
      loaded => { if (current) setCenter(loaded) },
      error => { reportUiError("notification-center.load", error); if (current) setFailed(true) },
    )
    return () => { current = false }
  }, [center, failed])
  if (center) return <center.NotificationCenterWindow {...props} />
  if (failed) return <div className="placeholder-view" role="alert" data-notification-center-load="failed" {...cachedViewMarks("notifications", true)}><p>The Notification center did not load.</p><button type="button" className="button-inverted" data-action="retry-notification-center" onClick={() => setFailed(false)}>Retry</button></div>
  return <LoadingMark {...cachedViewMarks("notifications", false)} />
}

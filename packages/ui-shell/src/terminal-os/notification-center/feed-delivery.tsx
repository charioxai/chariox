// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import type { Navigator, NotificationSubscriptionRow, NotificationTraceLine } from "@chariox/terminal-domain"
import { subscriptionTrace, type SubscriptionEntry } from "../data/use-person-subscriptions.js"
import { reportBackgroundReadError } from "../ui-error.js"

const relative = new Intl.RelativeTimeFormat("en", { numeric: "always" })
function ago(at: number, now: number) {
  const minutes = Math.floor((now - at) / 60_000)
  if (minutes < 1) return "just now"
  if (minutes < 60) return relative.format(-minutes, "minute")
  if (minutes < 1440) return relative.format(-Math.floor(minutes / 60), "hour")
  return relative.format(-Math.floor(minutes / 1440), "day")
}

/** The subscription list already follows the Inbox. Read details only when its delivery changes. */
export function useFeedDeliveries(navigator: Navigator, entry: SubscriptionEntry, row: NotificationSubscriptionRow) {
  const { connected, key, kernel: { id } } = entry
  const { subscriptionId, fired, lastFiredAtMs } = row
  const [result, setResult] = useState<{ key: string; fired: number; at: number | null; lines: readonly NotificationTraceLine[] } | null>(null)
  useEffect(() => {
    if (!connected || !fired) return
    let current = true
    void subscriptionTrace(navigator, id, subscriptionId).then(lines => {
      if (current) setResult({ key, fired, at: lastFiredAtMs, lines: lines.filter(line => line.outcome === "delivered") })
    }).catch(error => reportBackgroundReadError("subscriptions.trace", error))
    return () => { current = false }
  }, [navigator, connected, key, id, subscriptionId, fired, lastFiredAtMs])
  return result && result.key === key && result.fired === fired && result.at === lastFiredAtMs ? result.lines : null
}

export function FeedDelivery({ navigator, entry, row, now, status }: {
  readonly navigator: Navigator
  readonly entry: SubscriptionEntry
  readonly row: NotificationSubscriptionRow
  readonly now: number
  readonly status: string
}) {
  const latest = useFeedDeliveries(navigator, entry, row)?.[0]
  const at = latest?.atMs ?? row.lastFiredAtMs
  return <td colSpan={3} data-feed-delivery>
    <div>
      {row.fired === 0 ? "Nothing yet" : <>
        {latest?.title ?? "Last update"} {at !== null && <time>Sent {ago(at, now)}.</time>}
      </>}
      {row.health !== "ok" && <strong> {status}</strong>}
    </div>
  </td>
}

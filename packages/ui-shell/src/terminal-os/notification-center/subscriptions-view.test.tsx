// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, type ComponentProps } from "react"
import { createRoot } from "react-dom/client"
import type { WorkflowNotificationSourceSummary } from "@chariox/kernel-client/notifications"
import { readNotificationSubscriptions } from "@chariox/terminal-domain/notification-subscriptions"
import { SubscriptionsView } from "./subscriptions-view.js"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

// Measured in Chrome at the usual text size: the words "Last fired" take 60 px; the sort arrow, its gap and the cell's padding take 32 px.
const LAST_FIRED_HEADING = 92
// The shared table never gets narrower than 864 px (it scrolls instead); the row menu's column takes a fixed 34 px of that.
const SHARED_WIDTH_AT_THE_NARROWEST = 864 - 34

test("the heading Last fired of the Subscriptions table fits at the table's smallest width", async t => {
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  const props = { navigator: {}, entries: [], kernels: [], actions: {}, selected: null, select: () => {}, openTurn: () => {} } as unknown as ComponentProps<typeof SubscriptionsView>
  await act(async () => { root.render(<SubscriptionsView {...props} />) })

  const headings = [...container.querySelectorAll("thead th")].map(heading => (heading.textContent ?? "").trim())
  const widths = [...container.querySelectorAll<HTMLTableColElement>("colgroup col")].map(column => column.style.width)
  assert.equal(widths.length, headings.length)
  const shares = widths.filter(width => /^[\d.]+%$/.test(width)).map(Number.parseFloat)
  assert.equal(shares.length, widths.length - 1, "every column but the row menu has a share")
  assert.equal(shares.reduce((sum, share) => sum + share, 0), 100)

  const lastFired = Number.parseFloat(widths[headings.indexOf("Last fired")] ?? "")
  assert.ok(SHARED_WIDTH_AT_THE_NARROWEST * lastFired / 100 >= LAST_FIRED_HEADING, `${lastFired}% is too narrow for the heading`)
})

test("a feed names the latest delivery and its time, never a filtered item or another subscription", async t => {
  const container = document.createElement("div")
  document.body.append(container)
  const root = createRoot(container)
  t.after(async () => { await act(async () => root.unmount()); container.remove() })
  const now = Date.now()
  const delivered = "Garden: pine-kit 2.4.1 is available."
  let reads = 0
  const kernel = { id: "home", name: "Meadow", projects: [] }
  const navigator = { requestKernel: async () => {
    reads++
    return { NotificationTrace: { lines: [
      { occurrence_id: "new", at_ms: now, title: "Not sent", outcome: "filtered" },
      { occurrence_id: "sent", at_ms: now - 145_000, title: delivered, outcome: "delivered" },
    ] } }
  } }
  const render = async (id: string, count: number, kind: WorkflowNotificationSourceSummary["kind"] = "feed") => {
    const source: WorkflowNotificationSourceSummary = {
      kind, source_id: "feed_garden", kernel_id: "home", session_id: "feed_garden", workflow_id: "garden",
      exit_node_id: "software_updates", exit_ordinal: 0, name: "Software updates", display_name: "Software updates · Garden", available: true,
    }
    const decoded = readNotificationSubscriptions({ NotificationSubscriptions: {
      subscriptions: [{
        subscription: { subscription_id: id, session_id: "room", target_kind: "agent", agent_id: "june", source_id: source.source_id },
        subscriber_name: "June", source, health: "ok", fired: count, last_fired_at_ms: count ? now - 145_000 : null, options: [],
      }],
      responsibilities: [],
    } })
    const row = decoded?.subscriptions[0]
    assert.ok(row)
    assert.equal(row.source?.kind, kind)
    const entries = [{ key: id, kernel, connected: true, roomTitle: "Garden", line: { kind: "subscription", row } }]
    const props = { navigator, entries, kernels: [kernel], actions: {}, selected: null, select: () => {}, openTurn: () => {} } as unknown as ComponentProps<typeof SubscriptionsView>
    await act(async () => { root.render(<SubscriptionsView {...props} />) })
    return container.querySelector("tbody")?.textContent ?? ""
  }
  const text = await render("one", 1)
  assert.ok(text.includes(delivered), text)
  assert.match(text, /2 minutes ago/)
  assert.doesNotMatch(text, /Not sent|\bOK\b/)
  await render("one", 1)
  assert.equal(reads, 1)
  const next = await render("two", 0)
  assert.match(next, /Nothing yet/)
  assert.ok(!next.includes(delivered))
  for (const kind of ["watcher", "app_event"] as const) {
    await render(kind, 1, kind)
    assert.equal(container.querySelector("[data-feed-delivery]"), null)
    assert.equal(container.querySelectorAll("tbody td[data-numeric]").length, 2)
  }
  assert.equal(reads, 1)
})

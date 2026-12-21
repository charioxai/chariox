// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { decodeWindowResources, personSubscriptionsResource } from "../data/window-resources.js"
import {
  readNotificationSubscriptions,
  readNotificationTrace,
  readSubscriptionHealth,
} from "./notification-subscriptions.js"

await decodeWindowResources()

test("notification-subscriptions avoids filter, flatMap, and find allocations when parsing subscriptions, traces, and cached state", () => {
  const originalFilter = Array.prototype.filter
  const originalFlatMap = Array.prototype.flatMap
  const originalFind = Array.prototype.find

  let filterCalls = 0
  let flatMapCalls = 0
  let findCalls = 0

  Array.prototype.filter = function (this: unknown[], ...args: Parameters<typeof originalFilter>) {
    filterCalls += 1
    return originalFilter.apply(this, args)
  } as typeof Array.prototype.filter
  Array.prototype.flatMap = function (this: unknown[], ...args: Parameters<typeof originalFlatMap>) {
    flatMapCalls += 1
    return originalFlatMap.apply(this, args)
  } as typeof Array.prototype.flatMap
  Array.prototype.find = function (this: unknown[], ...args: Parameters<typeof originalFind>) {
    findCalls += 1
    return originalFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    assert.equal(readSubscriptionHealth("ok"), "ok")
    assert.equal(readSubscriptionHealth("unknown"), null)

    const parsed = readNotificationSubscriptions({
      NotificationSubscriptions: {
        subscriptions: [
          {
            subscription: { subscription_id: "sub-1", session_id: "room-1", target_kind: "agent", agent_id: "agent-1" },
            source: {
              source_id: "src-1",
              kernel_id: "k1",
              name: "pr",
              display_name: "GitHub PR",
              kind: "app_event",
              options: [{ name: "number", label: "PR number" }],
            },
            subscriber_name: "Reviewer",
            prompt: "Review",
            options: [{ name: "number", value: 42 }, { name: "branch", value: "main" }],
            once: true,
            paused: false,
            mode: "steer",
            fired: 3,
            last_fired_at_ms: 1_000,
            responsible_for: null,
            health: "ok",
          },
          { subscription: { subscription_id: "broken" } },
        ],
        responsibilities: [
          { session_id: "room-1", workflow_id: "wf-1", workflow_name: "Deploy", fired: 1, last_fired_at_ms: 500 },
        ],
      },
    })
    assert.ok(parsed)
    assert.equal(parsed.subscriptions.length, 1)
    assert.deepEqual(parsed.subscriptions[0]?.filter, ["PR number 42", "branch main"])
    assert.equal(parsed.responsibilities.length, 1)

    const trace = readNotificationTrace({
      NotificationTrace: {
        lines: [
          { occurrence_id: "o1", at_ms: 100, outcome: "delivered", title: "Opened", detail: null, turn: { agent_id: "a1", prompt_id: "p1" } },
          { occurrence_id: "o2", at_ms: 200, outcome: "invalid", title: "Bad" },
        ],
      },
    })
    assert.ok(trace)
    assert.equal(trace.length, 1)
    assert.equal(trace[0]?.outcome, "delivered")

    const sanitized = personSubscriptionsResource.sanitize(parsed)
    assert.ok(sanitized)
    assert.deepEqual(sanitized, parsed)

    assert.equal(filterCalls, 0)
    assert.equal(flatMapCalls, 0)
    assert.equal(findCalls, 0)
  } finally {
    Array.prototype.filter = originalFilter
    Array.prototype.flatMap = originalFlatMap
    Array.prototype.find = originalFind
  }
})

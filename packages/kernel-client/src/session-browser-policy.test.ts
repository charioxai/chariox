import assert from "node:assert/strict"
import test from "node:test"

import {
  clampSessionBrowserIndex,
  DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT,
  nextSessionBrowserIndex,
  resolveSessionBrowserKeyAction,
  sessionBrowserPreviewSessions,
  sessionBrowserVisibleSessions,
} from "./session-browser-policy.js"

test("resolveSessionBrowserKeyAction ignores inactive or modified events", () => {
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: false,
    event: { name: "enter" },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "ignore" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter", eventType: "release" },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "ignore" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter", ctrl: true },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "ignore" })
})

test("resolveSessionBrowserKeyAction handles close and movement keys", () => {
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "escape" },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "close" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "up" },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "move", delta: -1 })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "down" },
    sessionCount: 1,
    selectedIndex: 0,
  }), { action: "move", delta: 1 })
})

test("resolveSessionBrowserKeyAction handles empty, submit, and lifecycle keys", () => {
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter" },
    sessionCount: 0,
    selectedIndex: 0,
  }), { action: "empty" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter" },
    sessionCount: 2,
    selectedIndex: 1,
  }), { action: "submit", selectedIndex: 1 })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "a" },
    sessionCount: 2,
    selectedIndex: 1,
  }), { action: "lifecycle", selectedIndex: 1, lifecycleAction: "archive" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "delete" },
    sessionCount: 2,
    selectedIndex: 1,
  }), { action: "lifecycle", selectedIndex: 1, lifecycleAction: "delete" })
})

test("nextSessionBrowserIndex wraps across available sessions", () => {
  assert.equal(nextSessionBrowserIndex(0, -1, 3), 2)
  assert.equal(nextSessionBrowserIndex(2, 1, 3), 0)
  assert.equal(nextSessionBrowserIndex(2, 1, 0), 2)
})

test("sessionBrowserVisibleSessions filters ended sessions and sorts by recent activity", () => {
  assert.deepEqual(sessionBrowserVisibleSessions([
    session("old", { status: "Created", created_at_ms: 1 }),
    session("ended", { status: "Ended", created_at_ms: 100 }),
    session("recent", { status: "Active", last_activity_at_ms: 20, created_at_ms: 2 }),
    session("activity", { status: "Active", last_activity_at_ms: 30, last_used_at_ms: 5000, created_at_ms: 3 }),
    session("prompted", { status: "Active", last_prompt_sent_at_ms: 40, last_activity_at_ms: 10, created_at_ms: 4 }),
  ]).map((session) => session.id), ["activity", "recent", "prompted", "old"])
})

test("sessionBrowserPreviewSessions returns a bounded visible session preview", () => {
  assert.equal(DEFAULT_SESSION_BROWSER_PREVIEW_LIMIT, 2)
  assert.deepEqual(sessionBrowserPreviewSessions([
    session("one", { created_at_ms: 1 }),
    session("two", { created_at_ms: 2 }),
    session("three", { created_at_ms: 3 }),
    session("ended", { status: "Ended", created_at_ms: 4 }),
  ]).map((session) => session.id), ["three", "two"])
  assert.deepEqual(sessionBrowserPreviewSessions([
    session("one", { created_at_ms: 1 }),
    session("two", { created_at_ms: 2 }),
  ], 1).map((session) => session.id), ["two"])
  assert.deepEqual(sessionBrowserPreviewSessions([
    session("one", { created_at_ms: 1 }),
  ], -1), [])
})

test("clampSessionBrowserIndex keeps selection in range", () => {
  assert.equal(clampSessionBrowserIndex(-1, 3), 0)
  assert.equal(clampSessionBrowserIndex(5, 3), 2)
  assert.equal(clampSessionBrowserIndex(5, 0), 0)
  assert.equal(clampSessionBrowserIndex(Number.NaN, 3), 0)
  assert.equal(clampSessionBrowserIndex(1, Number.NaN), 0)
  assert.equal(clampSessionBrowserIndex(1.9, 3.8), 1)
})

test("session browser policy guards non-integer and non-finite indices and limits", () => {
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter" },
    sessionCount: 2,
    selectedIndex: Number.NaN,
  }), { action: "empty" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "enter" },
    sessionCount: 2,
    selectedIndex: 0.5,
  }), { action: "empty" })
  assert.deepEqual(resolveSessionBrowserKeyAction({
    open: true,
    event: { name: "a" },
    sessionCount: Number.NaN,
    selectedIndex: 0,
  }), { action: "empty" })
  assert.equal(nextSessionBrowserIndex(Number.NaN, 1, 3), 0)
  assert.equal(nextSessionBrowserIndex(0, Number.POSITIVE_INFINITY, 3), 0)
  assert.equal(nextSessionBrowserIndex(1, 1, Number.NaN), 1)
  assert.deepEqual(sessionBrowserPreviewSessions([
    session("one", { created_at_ms: 1 }),
  ], Number.NaN), [])
})

function session(id: string, overrides: Partial<Parameters<typeof sessionBrowserVisibleSessions>[0][number]> = {}) {
  return {
    id,
    status: "Created",
    created_at_ms: 1,
    ...overrides,
  }
}

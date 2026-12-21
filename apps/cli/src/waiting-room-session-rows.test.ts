import assert from "node:assert/strict"
import test from "node:test"
import { roomListTimestampLabel } from "@chariox/kernel-client/room-list-activity"

import type { SessionListEntry } from "./sessions.js"
import {
  MAX_VISIBLE_WAITING_ROOM_SESSIONS as MAX_VISIBLE_ROOM_LIST_SESSIONS,
  waitingRoomMenuMinWidth as roomListMenuMinWidth,
  waitingRoomPreviewSessions as roomListPreviewSessions,
  sessionLastActiveMs,
  waitingRoomSessionRows as buildSessionRows,
  waitingRoomSessionTitleWidth as roomListSessionTitleWidth,
  waitingRoomSessions as roomListSessions,
} from "./waiting-room-session-rows.js"

test("room list session rows render active sessions with stable columns", () => {
  const sessions = [
    session({ id: "session-old", last_activity_at_ms: Date.UTC(2026, 0, 1, 10, 0), last_used_at_ms: Date.UTC(2026, 0, 1, 10, 0) }),
    session({
      id: "session-working",
      alias: "frontend",
      status: "Active",
      host_daemon_id: "home-kernel",
      host_machine_id: "home-machine",
      workspace_live_sync_mode: "managed",
      last_activity_at_ms: Date.UTC(2026, 0, 2, 10, 0),
      last_used_at_ms: Date.UTC(2026, 0, 2, 10, 0),
      activity: {
        agent_count: 2,
        working_agent_count: 1,
        active_prompt_count: 0,
        queued_prompt_count: 0,
        error_agent_count: 0,
        remote_agent_count: 1,
        missing_worker_provider_run_count: 1,
      },
    }),
  ]

  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    sessions,
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(rows[0]?.id, "session-header")
  assert.equal(rows[1]?.id, "session:session-working")
  assert.equal(rows[1]?.title, "* session-working (frontend)")
  assert.equal(rows[1]?.value, "Working")
  assert.equal(rows[1]?.columns?.[1]?.trim(), "home-kernel@home-machine")
  assert.equal(rows[1]?.columns?.[2]?.trim(), "1 top-level agent working")
  assert.equal(rows[1]?.columns?.[3]?.trim(), "run /kernel remote-runtime; identify the affected remote/slice agent and worker before sending prompts to that agent")
  assert.equal(rows[1]?.columns?.[4]?.trim(), roomListTimestampLabel(Date.UTC(2026, 0, 2, 10, 0)))
  assert.equal(rows[1]?.focused, true)
})

test("room list session rows surface active and queued prompt counts", () => {
  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    [
      session({
        id: "session-queued",
        activity: {
          agent_count: 2,
          working_agent_count: 1,
          active_prompt_count: 1,
          queued_prompt_count: 2,
          error_agent_count: 0,
        },
      }),
    ],
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(rows[0]?.columns?.[2]?.trim(), "Work")
  assert.equal(rows[1]?.value, "Working")
  assert.equal(rows[1]?.columns?.[2]?.trim(), "1 top-level agent working, 1 active prompt, 2 queued prompts")
})

test("room list session rows render queued-only sessions as queued, not working", () => {
  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    [
      session({
        id: "session-queued-only",
        activity: {
          agent_count: 1,
          working_agent_count: 0,
          active_prompt_count: 0,
          queued_prompt_count: 1,
          error_agent_count: 0,
        },
      }),
    ],
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(rows[1]?.value, "Queued")
  assert.equal(rows[1]?.columns?.[0]?.trim(), "Queued")
  assert.equal(rows[1]?.columns?.[2]?.trim(), "1 queued prompt")
})

test("room list session rows render done status for unread idle output", () => {
  const sessions = [
    session({
      id: "session-done",
      status: "Active",
      activity: {
        agent_count: 1,
        working_agent_count: 0,
        active_prompt_count: 0,
        queued_prompt_count: 0,
        error_agent_count: 0,
        unread_idle_agent_count: 1,
      },
    }),
  ]

  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    sessions,
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(rows[1]?.title, "session-done")
  assert.equal(rows[1]?.value, "Done")
  assert.equal(rows[1]?.columns?.[0]?.trim(), "Done")
  assert.equal(rows[1]?.columns?.[2]?.trim(), "-")
})

test("room list session rows render mixed status for active work with unread idle output", () => {
  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    [
      session({
        id: "session-mixed",
        status: "Active",
        activity: {
          agent_count: 2,
          working_agent_count: 1,
          active_prompt_count: 0,
          queued_prompt_count: 0,
          error_agent_count: 0,
          unread_idle_agent_count: 1,
        },
      }),
    ],
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(rows[1]?.title, "* session-mixed")
  assert.equal(rows[1]?.value, "Working+Done")
  assert.equal(rows[1]?.columns?.[0]?.trim(), "Working+Done")
})

test("room list session rows render loading and empty states", () => {
  assert.deepEqual(buildSessionRows(
    { focus: "join-sessions", sessionIndex: 0 },
    [],
    { inventoryLoading: true, loadingText: "loading..", titleWidth: 24 },
  ).map((row) => row.id), ["sessions-loading"])

  assert.deepEqual(buildSessionRows(
    { focus: "join-sessions", sessionIndex: 0 },
    [],
    { inventoryLoading: false, loadingText: "loading", titleWidth: 24 },
  ).map((row) => row.id), ["no-sessions"])
})

test("room list session rows surface aggregate home-proxy recovery", () => {
  const sessions = [
    session({
      id: "session-tools",
      status: "Active",
      workspace_live_sync_mode: "tracked",
      activity: {
        agent_count: 2,
        working_agent_count: 0,
        active_prompt_count: 0,
        queued_prompt_count: 0,
        error_agent_count: 0,
        remote_agent_count: 1,
        home_proxy_agent_count: 1,
        remote_extension_sync_issue_count: 1,
        remote_extension_pending_revoke_count: 1,
      },
    }),
  ]

  const rows = buildSessionRows(
    { focus: "session", sessionIndex: 0 },
    sessions,
    { inventoryLoading: false, loadingText: "loading", titleWidth: 32 },
  )

  assert.equal(
    rows[1]?.columns?.[2]?.trim(),
    "-",
  )
  assert.equal(
    rows[1]?.columns?.[3]?.trim(),
    "keep the home revoke in place; run /kernel remote-runtime to identify affected agents, then use /extension sync-status and /extension sync-retry after the worker reconnects",
  )
})

test("room list session helpers filter, sort, and size preview rows", () => {
  const sessions = [
    session({ id: "ended", status: "Ended", last_prompt_sent_at_ms: Date.UTC(2026, 0, 6) }),
    session({ id: "prompt", last_prompt_sent_at_ms: Date.UTC(2026, 0, 5) }),
    session({ id: "activity", last_activity_at_ms: Date.UTC(2026, 0, 4) }),
    session({ id: "last-used", last_used_at_ms: Date.UTC(2026, 0, 3) }),
    session({ id: "created", created_at_ms: Date.UTC(2026, 0, 2), last_used_at_ms: null }),
  ]

  assert.deepEqual(roomListSessions(sessions).map((entry) => entry.id), [
    "activity",
    "created",
    "last-used",
    "prompt",
  ])
  assert.equal(roomListPreviewSessions(sessions).length, MAX_VISIBLE_ROOM_LIST_SESSIONS)
  assert.equal(roomListSessionTitleWidth(sessions) >= 24, true)
  assert.equal(roomListMenuMinWidth(sessions) > roomListSessionTitleWidth(sessions), true)
})

test("room list session recency uses only semantic activity or creation", () => {
  assert.equal(sessionLastActiveMs(session({
    last_prompt_sent_at_ms: 40,
    last_activity_at_ms: 30,
    created_at_ms: 20,
    last_used_at_ms: 10,
  })), 30)
  assert.equal(sessionLastActiveMs(session({
    last_prompt_sent_at_ms: null,
    last_activity_at_ms: 30,
    created_at_ms: 20,
    last_used_at_ms: 10,
  })), 30)
  assert.equal(sessionLastActiveMs(session({
    last_prompt_sent_at_ms: null,
    last_activity_at_ms: null,
    created_at_ms: 20,
    last_used_at_ms: 10,
  })), 20)
  assert.equal(sessionLastActiveMs(session({
    last_prompt_sent_at_ms: null,
    last_activity_at_ms: null,
    created_at_ms: 0,
    last_used_at_ms: 10,
  })), 0)
})

function session(overrides: Partial<SessionListEntry> = {}): SessionListEntry {
  return {
    id: "session-1",
    alias: null,
    worktree_id: "/workspace/tree",
    status: "Active",
    created_at_ms: Date.UTC(2026, 0, 1, 9, 0),
    last_used_at_ms: Date.UTC(2026, 0, 1, 9, 0),
    ...overrides,
  }
}

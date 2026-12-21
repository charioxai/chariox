import assert from "node:assert/strict"
import test from "node:test"

import type { RuntimeSession, SessionHistoryOutline } from "./kernel-types.js"
import {
  providerRunRecoveryActions,
  remoteWorkerProviderRunIsMissing,
  sessionNeedsAttachedRuntimeCatchUp,
} from "./provider-run-recovery.js"
import { syncQueuedPromptTranscriptEntriesByAgent } from "./queued-prompt-strip-state.js"
import {
  sessionHistoryCursorForVisibleAgent,
  sessionHistoryOutlineBlobToolId,
  sessionHistoryOutlinePrefetchBlobIds,
  sessionHistoryOutlineTurnDisplayId,
} from "./session-history-outline.js"
import { sessionHasTurnWork, sessionPromptWorkByAgent } from "./session-prompt-work.js"
import { executeNotificationCommand } from "./shell-notification-command.js"

function makeSession(overrides: Partial<RuntimeSession> = {}): RuntimeSession {
  return {
    id: "session-1",
    project_id: "project-default",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: 0,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: [],
    config_state: { version: 1, values: {} },
    ...overrides,
  }
}

test("queued prompt strip sync guards prototype agent keys and non-array entry values", () => {
  const session = makeSession({
    agents: [{
      id: "toString",
      agent_ref: "toString",
      session_id: "session-1",
      alias: null,
      provider: "codex",
      model: "gpt-5",
      state: "Idle",
      is_processing: false,
      grid_row: 0,
      grid_col: 0,
      grid_row_span: 1,
      grid_col_span: 1,
      worktree_id: null,
      created_at_ms: 1,
      last_activity_at_ms: 1,
    }],
    agent_activity: {
      toString: {
        status: "idle" as const,
        prompt_status: "none" as const,
        busy: false,
        active_prompt_count: 0,
        queued_prompt_count: 0,
        unread_idle_output: false,
      },
    },
  })
  const synced = syncQueuedPromptTranscriptEntriesByAgent(
    { bad: null as unknown as Array<{ id: number; text: string }> },
    session,
  )
  assert.equal(synced.changed, false)
})

test("session history outline helpers handle null preview JSON, non-array turns/agents, and NaN turn index", () => {
  assert.equal(sessionHistoryOutlineBlobToolId({ kind: "provider_tool", preview: "null" }), null)
  assert.equal(sessionHistoryOutlineBlobToolId({ kind: "provider_tool", preview: "[]" }), null)
  assert.equal(sessionHistoryCursorForVisibleAgent({ agents: null } as unknown as SessionHistoryOutline, "a1"), null)
  assert.deepEqual(sessionHistoryOutlinePrefetchBlobIds({ turns: null as unknown as [] }), [])
  assert.equal(
    sessionHistoryOutlineTurnDisplayId(
      {
        user_prompt: {
          entry_index: Number.NaN,
          fragment_start: 0,
          fragment_end: 2,
          total_chars: 2,
          entry: { kind: "user_prompt", text: "hi", timestamp_ms: 1 },
        },
      },
      Number.NaN,
    ),
    1,
  )
})

test("session-prompt-work and provider-run-recovery guard blank run IDs and malformed agent arrays", () => {
  assert.equal(sessionHasTurnWork({ ...makeSession(), agents: null as unknown as RuntimeSession["agents"] }), false)
  assert.deepEqual(sessionPromptWorkByAgent({ ...makeSession(), agents: null as unknown as RuntimeSession["agents"] }), {})
  assert.equal(sessionNeedsAttachedRuntimeCatchUp(makeSession({ active_provider_run_id: "   " })), false)
  assert.deepEqual(providerRunRecoveryActions({ agent: null as unknown as never }), [])
  assert.equal(remoteWorkerProviderRunIsMissing({ agent: null as unknown as never }), false)
})

test("shell-notification-command rejects malformed limits/flag values, prototype variants, and non-finite timestamps", async () => {
  const client = { send: async () => ({}) }
  const badLimit = await executeNotificationCommand(["catalog", "--limit", "10abc"], client)
  assert.equal(badLimit.ok, false)
  assert.match(badLimit.message ?? "", /--limit must be between 1 and 50/)

  const missingCategory = await executeNotificationCommand(["catalog", "--category", "--limit", "5"], client)
  assert.equal(missingCategory.ok, false)
  assert.match(missingCategory.message ?? "", /--category requires a value/)

  // Prototype-inherited response variant must be rejected
  await assert.rejects(
    executeNotificationCommand(["connection", "show", "conn-1"], {
      send: async () => Object.create({ EventConnection: { connection: { connection_id: "conn-1" } } }),
    }),
    /expected EventConnection/,
  )

  // Non-finite timestamps in connection and event formatting must not throw RangeError
  const shown = await executeNotificationCommand(["connection", "show", "conn-1"], {
    send: async () => ({
      EventConnection: {
        connection: {
          connection_id: "conn-1",
          lifecycle_state: "connected",
          generator_id: "github",
          attached_trigger_count: 1,
          last_validated_at_ms: Number.POSITIVE_INFINITY,
          last_successful_health_check_at_ms: Number.NaN,
        },
      },
    }),
  })
  assert.equal(shown.ok, true)
  assert.match(shown.message ?? "", /last validated=never/)

  const events = await executeNotificationCommand(["connection", "events", "conn-1"], {
    send: async () => ({
      EventConnectionEvents: {
        page: {
          events: [{
            delivery_id: "del-1",
            event_type: "push",
            connection_scope: "repo",
            status: "delivered",
            received_at_ms: Number.NaN,
            published_at_ms: Number.POSITIVE_INFINITY,
          }],
        },
      },
    }),
  })
  assert.equal(events.ok, true)
  assert.match(events.message ?? "", /received=unknown-time/)
})

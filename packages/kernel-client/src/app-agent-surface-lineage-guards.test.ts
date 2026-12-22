import assert from "node:assert/strict"
import test from "node:test"

import { makeAgent, makeSession } from "./shell-executor.test-support.js"
import { executeAppCommand, formatAppViewInspection } from "./shell-app-command.js"
import {
  formatAgentInspectSummary,
  formatAgentListSummary,
  formatAgentSubstituteSummary,
} from "./shell-agent-format.js"
import { derivePromptInputMaxHeight } from "./prompt-surface-state.js"
import { resolveSessionAgentReference } from "./session-agent-resolver.js"
import {
  prependTranscriptEntriesWithoutDuplicateRenderableLineage,
  stripTranscriptDisplayOnlyEntries,
  transcriptEntryLineageKeys,
  transcriptTurnIsCollapsible,
  type TranscriptLineageEntry,
  type TranscriptTurnDisplayEntry,
} from "./transcript-entry-lineage.js"

test("shell-app-command guards non-finite timestamps, prototype-chain codes, unsafe revisions, and malformed catalogs", async () => {
  const logs = await executeAppCommand(["logs", "todo"], {
    send: async () => ({
      AppLogs: {
        installation_id: "todo",
        entries: [
          { sequence: "1", at_ms: Number.NaN, level: "warn", message: "nan-ts", fields: {} },
          { sequence: "2", at_ms: 1e20, level: "info", message: "huge-ts", fields: {} },
        ],
      },
    }),
  })
  assert.equal(logs.ok, true)
  assert.match(logs.message!, /unknown-time WARN\s+nan-ts/)
  assert.match(logs.message!, /unknown-time INFO\s+huge-ts/)

  const standing = await executeAppCommand(["standing", "list", "todo"], {
    send: async () => ({
      AppStanding: {
        installation_id: "todo",
        standing: [{
          standing_id: "st-1",
          repo: "org/repo",
          class: "review",
          account: "acct",
          expires_at_ms: Number.POSITIVE_INFINITY,
          uses: 0,
        }],
      },
    }),
  })
  assert.equal(standing.ok, true)
  assert.match(standing.message!, /until unknown-time/)

  const protoErr = await executeAppCommand(["status", "todo"], {
    send: async () => ({ AppRequestFailed: { code: "toString" } }),
  })
  assert.equal(protoErr.ok, false)
  assert.equal(protoErr.message, "App request failed.")

  const unsafeRev = await executeAppCommand(
    ["automation", "disable", "todo", "reminders", "99999999999999999999999"],
    { send: async () => { throw new Error("unexpected send") } },
  )
  assert.equal(unsafeRev.ok, false)

  assert.throws(
    () => formatAppViewInspection({
      installation_id: "todo",
      generation: "1",
      target_id: "t1",
      development: false,
      catalog_json: JSON.stringify({ actions: null, registrations: [], warnings: [] }),
    }),
    /invalid App catalog/,
  )
})

test("shell-agent-format guards non-finite timestamps and malformed arrays", () => {
  const agent = makeAgent({
    id: "agent-1",
    agent_ref: "agent-1",
    created_at_ms: Number.NaN,
    last_activity_at_ms: 1e20,
    substitution_timeout_ms: Number.NaN,
    substitutes: [{ provider: "codex", model: "gpt-5.4" }],
  })
  const inspected = formatAgentInspectSummary(agent, [] as never)
  assert.match(inspected, /created: <none>/)
  assert.match(inspected, /last activity: <none>/)

  const subs = formatAgentSubstituteSummary(agent)
  assert.match(subs, /timeout default/)

  assert.equal(formatAgentListSummary(null as unknown as typeof agent[]), "no agents in session")
})

test("prompt-surface-state returns safe minimum height for non-finite terminal heights", () => {
  assert.equal(derivePromptInputMaxHeight({ attached: true, terminalHeight: Number.NaN }), 6)
  assert.equal(derivePromptInputMaxHeight({ attached: true, terminalHeight: Number.POSITIVE_INFINITY }), 6)
  assert.equal(derivePromptInputMaxHeight({ attached: true, terminalHeight: 30.8 }), 19)
  assert.equal(derivePromptInputMaxHeight({ attached: false, terminalHeight: 30 }), 6)
})

test("session-agent-resolver handles missing agents array safely", () => {
  const brokenSession = { ...makeSession({}), agents: undefined as unknown as [] }
  assert.deepEqual(resolveSessionAgentReference(brokenSession, "agent-1", null), {
    agent: null,
    error: "no focused agent available",
  })
  assert.deepEqual(resolveSessionAgentReference(brokenSession, null, "agent-1"), {
    agent: null,
    error: "agent 'agent-1' not found",
  })
})

test("transcript-entry-lineage guards non-array lists, non-string text, and NaN turnId", () => {
  assert.deepEqual(stripTranscriptDisplayOnlyEntries(null as unknown as TranscriptTurnDisplayEntry[]), [])
  assert.equal(
    transcriptTurnIsCollapsible([
      { id: 1, role: "tool", turnId: Number.NaN },
      { id: 2, role: "assistant", turnId: Number.NaN },
    ], Number.NaN),
    true,
  )
  const keys = transcriptEntryLineageKeys({
    role: "assistant",
    text: undefined as unknown as string,
    turnId: Number.NaN,
  })
  assert.deepEqual(keys, [])
  assert.deepEqual(
    prependTranscriptEntriesWithoutDuplicateRenderableLineage(
      null as unknown as TranscriptLineageEntry[],
      null as unknown as TranscriptLineageEntry[],
    ),
    [],
  )
})

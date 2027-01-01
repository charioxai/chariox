import assert from "node:assert/strict"
import test from "node:test"
import { createDefaultShellContext, parseShellCommand } from "./shell-core.js"
import { makeSession } from "./shell-executor.test-support.js"
import { recordedSessionStateReply } from "./recorded-kernel-wire.test-support.js"
import { executePromptSettingsCommand } from "./shell-prompt-settings-command.js"
import { executeRecallCommand } from "./shell-recall-command.js"
import { formatPromptBlob, formatPromptReply, formatPromptSummary, formatRecallEvents, formatSemanticRecallMatches } from "./shell-recall-format.js"
import { attachShellSession, expectSessionState } from "./shell-session-attachment.js"
import { sessionAttachedFooterSummary, sessionFooterHint, sessionVisibleAgentSummary } from "./shell-session-footer.js"
import { resolveShellSliceRef } from "./shell-slice-placement.js"

test("executePromptSettingsCommand rejects unknown flags, flag-as-id, and malformed catalogs", async () => {
  const requests: Record<string, unknown>[] = []
  const client = { send: async (req: Record<string, unknown>) => { requests.push(req); return {} } }
  assert.equal((await executePromptSettingsCommand(["list", "extra"], client)).ok, false)
  assert.equal((await executePromptSettingsCommand(["reset", "--confirm"], client)).ok, false)
  assert.equal((await executePromptSettingsCommand(["reset", "workflow/turn", "--bogus"], client)).ok, false)
  assert.equal((await executePromptSettingsCommand(["reset-all", "--bogus"], client)).ok, false)
  assert.equal(requests.length, 0)

  const inherited = Object.create({ PromptSettingsListed: { settings: [] } })
  await assert.rejects(
    executePromptSettingsCommand(["list"], { send: async () => inherited }),
    /did not return prompt settings/,
  )
  await assert.rejects(
    executePromptSettingsCommand(["list"], {
      send: async () => ({ PromptSettingsListed: { settings: [{ id: "", revision: -1 }] } }),
    }),
    /invalid prompt settings catalog/,
  )
})

test("executeRecallCommand rejects inherited variants and handles malformed payload fields", async () => {
  const context = createDefaultShellContext({ sessionId: "s1" })
  const inherited = Object.create({ RecallEvents: { events: [] } })
  await assert.rejects(
    executeRecallCommand(parseShellCommand("recall search test"), context, {
      client: { send: async () => inherited },
    }),
    /expected RecallEvents/,
  )
  const semantic = await executeRecallCommand(parseShellCommand("recall semantic-search test"), context, {
    client: { send: async () => ({ SemanticRecallEvents: { unavailable_reason: 123, answer: 456, results: "bad" } }) },
  })
  assert.equal(semantic.ok, true)
  assert.equal(semantic.message, "no semantic matches")
})

test("shell-recall-format survives out-of-range timestamps, NaN scores, and non-string text", () => {
  const formatted = formatRecallEvents([
    {
      event_id: "e1",
      sequence: 1,
      timestamp_ms: 1e16,
      kind: "provider_output",
      role: "assistant",
      content: "hello",
    } as never,
  ])
  assert.match(formatted, /^unknown-time provider_output\nhello$/)

  const semantic = formatSemanticRecallMatches([
    {
      event: { timestamp_ms: -9e15, kind: "provider_output", content: null },
      score_millis: Number.NaN,
      chunk_index: 1.5,
      chunk_text: 42,
      reason: 99,
    } as never,
  ])
  assert.equal(semantic, "unknown-time provider_output")
  assert.equal(formatPromptSummary([{ entry: { kind: "provider_output", text: null } } as never]), "(no summary output)")
  assert.equal(formatPromptReply([{ entry: { kind: "provider_output", text: 123 } } as never]), "(no reply output)")
  assert.equal(formatPromptBlob("p1", "Title", null as unknown as string), "p1 Title\n                        ")
})

test("shell-session-attachment rejects inherited variants and malformed SessionAttached payloads", async () => {
  const inheritedState = Object.create(recordedSessionStateReply({ replaceSession: makeSession({ id: "s1" }) }))
  assert.throws(() => expectSessionState(inheritedState), /expected SessionStateLoaded/)

  await assert.rejects(
    attachShellSession("s1", {
      clientId: "cli-1",
      client: { send: async () => ({ SessionAttached: { attachment: {} } }) },
    }),
    /malformed SessionAttached/,
  )
})

test("shell-session-footer normalizes non-finite and negative queue/client/agent counts", () => {
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: "p1",
    queueDepth: Number.POSITIVE_INFINITY,
    statusLine: "Connected.",
  }), "Processing p1.")
  assert.equal(sessionFooterHint({
    fatalError: null,
    activePromptId: null,
    queueDepth: Number.NaN,
    statusLine: "Connected.",
  }), "Connected.")

  const session = makeSession({
    id: "s1",
    collaboration_agent_counts: {
      total_agent_count: 0,
      owned_agent_count: Number.NaN,
      other_user_agent_count: -3,
      collaborator_count: Number.POSITIVE_INFINITY,
    },
  })
  assert.equal(sessionVisibleAgentSummary(session), "0 visible agents")
  assert.match(
    sessionAttachedFooterSummary({
      session,
      connectedClientCount: Number.NaN,
      multiAgentMode: false,
      sessionStatusMode: "idle",
      hotkeyToggleLabel: "F1",
    }),
    /0 CLIs connected • 0 visible agents/,
  )
})

test("resolveShellSliceRef rejects inherited variants and malformed SliceCreated/SlicesListed payloads", async () => {
  const inherited = Object.create({ SlicesListed: { slices: [] } })
  await assert.rejects(
    resolveShellSliceRef("slice-1", { workspace: "/repo", worktree: "/repo" }, "/repo", {
      client: { send: async () => inherited },
    }),
    /expected SlicesListed response/,
  )
  await assert.rejects(
    resolveShellSliceRef("new", { workspace: "/repo", worktree: "/repo" }, "/repo", {
      client: { send: async () => ({ SliceCreated: { slice: { id: "" } } }) },
    }),
    /expected SliceCreated response/,
  )
})

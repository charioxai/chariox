import assert from "node:assert/strict"
import test from "node:test"

import { makeAgent, makeSession } from "./shell-executor.test-support.js"
import {
  resolveWorkflowPublicationDeploymentContract,
  workflowPublicationDeploymentContractPath,
} from "./workflow-publication-deployment-contract.js"
import {
  applyTranscriptProviderChunk,
  normalizeTranscriptProviderChunk,
  transcriptStreamRuntimeOptions,
  type TranscriptStreamEntry,
} from "./transcript-stream-state.js"
import {
  sessionActivePromptLifecycleRecords,
  sessionPromptLifecycleTransition,
} from "./session-prompt-lifecycle.js"
import { sessionHasPendingPrompt } from "./session-prompt-identity.js"
import { sessionResponseLayout } from "./session-config-projection.js"

function baseContract(): Record<string, unknown> {
  const digest = `sha256:${"a".repeat(64)}`
  return {
    schema_version: 1,
    package_id: digest,
    artifact: {
      content_digest: digest,
      digest_algorithm: "sha256",
      digest_scope: "package_files_excluding_deployment_contract",
    },
    source: {
      publication_id: "publication-1",
      session_id: "session-1",
      workflow_id: "workflow-1",
      endpoint_id: "endpoint-1",
      creator_user_id: "user-1",
      captured_at_ms: 1,
    },
    compatibility: {
      package_version: 4,
      minimum_kernel_version: "0.1.0",
      minimum_local_daemon_protocol_version: 240,
    },
    routes: [{ id: "hook-1" }],
    provider_requirements: [],
    credential_slots: [{ slot_id: "provider:default" }],
    configuration: [],
    capabilities: {
      extensions: [],
      network: {
        policy_version: 1,
        default_action: "deny",
        destinations: [],
        provider_access: [],
      },
    },
    resources: {},
    presentation: {},
    signatures: [],
  }
}

test("workflow-publication-deployment-contract blocks null/drive paths, numeric TLDs, prototype keys, and cyclic objects", () => {
  assert.throws(
    () => workflowPublicationDeploymentContractPath({
      package_version: 4,
      deployment_contract: { path: "C:contract.json", schema_version: 1 },
    }),
    /safe relative/,
  )
  assert.throws(
    () => workflowPublicationDeploymentContractPath({
      package_version: 4,
      deployment_contract: { path: "contract.json\0.txt", schema_version: 1 },
    }),
    /safe relative/,
  )

  const pkg = {
    package_version: 4,
    deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
  }

  // Hex/octal IPv4 literal with all-numeric TLD must be rejected as non-canonical DNS
  const badHostContract = baseContract()
  ;((badHostContract.capabilities as Record<string, unknown>).network as Record<string, unknown>).destinations = [{
    id: "dest-1",
    host: { kind: "exact_dns", value: "0x7f.0.0.1" },
    ports: [443],
    protocols: ["tls"],
    credential_slots_bad: [],
  }]
  assert.throws(() => resolveWorkflowPublicationDeploymentContract(pkg, badHostContract), /invalid/)

  ;((badHostContract.capabilities as Record<string, unknown>).network as Record<string, unknown>).destinations = [{
    id: "dest-1",
    host: { kind: "exact_dns", value: "0x7f.0.0.1" },
    ports: [443],
    protocols: ["tls"],
    credential_slot_ids: [],
  }]
  assert.throws(
    () => resolveWorkflowPublicationDeploymentContract(pkg, badHostContract),
    /exact canonical DNS name/,
  )

  // Inherited prototype key must not satisfy requireExactKeys
  const protoNetwork = Object.create({ policy_version: 1, default_action: "deny", destinations: [], provider_access: [] })
  const protoContract = baseContract()
  ;(protoContract.capabilities as Record<string, unknown>).network = protoNetwork
  assert.throws(
    () => resolveWorkflowPublicationDeploymentContract(pkg, protoContract),
    /network policy fields are invalid/,
  )

  // Cyclic presentation object must not stack-overflow secret payload walk
  const cyclicContract = baseContract()
  const cyclic: Record<string, unknown> = { label: "ok" }
  cyclic.self = cyclic
  cyclicContract.presentation = cyclic
  assert.doesNotThrow(() => resolveWorkflowPublicationDeploymentContract(pkg, cyclicContract))
})

test("transcript-stream-state guards non-string chunks, non-array entries, and NaN counters/sequences", () => {
  assert.equal(normalizeTranscriptProviderChunk(undefined as unknown as string), "")
  assert.deepEqual(
    transcriptStreamRuntimeOptions({ entryCounter: Number.NaN, currentTurnId: Number.NaN }),
    { nextEntryId: 1, currentTurnId: null },
  )
  const applied = applyTranscriptProviderChunk(null as unknown as TranscriptStreamEntry[], {
    role: "assistant",
    chunk: "hello\r\nworld",
    nextEntryId: Number.NaN,
    metadata: { historySequence: Number.NaN },
  })
  assert.equal(applied.kind, "appended")
  assert.equal(applied.entries[0]?.id, 1)
  assert.equal(applied.entries[0]?.text, "hello\nworld")
  assert.equal(applied.entries[0]?.historySequenceRanges, undefined)
})

test("session-prompt-lifecycle and session-prompt-identity guard null sessions, non-array queues, and empty prompt ids", () => {
  assert.deepEqual(sessionActivePromptLifecycleRecords(null as unknown as ReturnType<typeof makeSession>), [])
  const transition = sessionPromptLifecycleTransition(
    null as unknown as ReturnType<typeof makeSession>,
    null as unknown as ReturnType<typeof makeSession>,
  )
  assert.equal(transition.activePromptChanged, false)
  assert.deepEqual(transition.settledAgentIds, [])

  const agent = makeAgent({ id: "agent-1", agent_ref: "agent-1" })
  const session = makeSession({
    agents: [agent],
    prompt_states: {
      "agent-1": {
        active_prompt: {
          id: "prompt-1",
          source_attachment_id: "att-1",
          target_agent_id: "agent-1",
          prompt: "hi",
          status: "Running",
        },
        queued_prompts: null as unknown as [],
      },
    },
  })
  assert.equal(sessionHasPendingPrompt(session, "agent-1", ""), false)
  assert.equal(sessionHasPendingPrompt(session, "agent-1", undefined as unknown as string), false)
  assert.equal(sessionHasPendingPrompt(session, "agent-1", "prompt-1"), true)
})

test("session-config-projection ignores inherited prototype keys and non-string layout values", () => {
  const inheritedValues = Object.create({ "ui.multiAgentResponseLayout": "split" }) as Record<string, string>
  assert.equal(
    sessionResponseLayout({ config_state: { values: inheritedValues } as never }),
    "individual",
  )
  assert.equal(
    sessionResponseLayout({ config_state: { values: { "ui.multiAgentResponseLayout": 42 as unknown as string } } as never }, "split"),
    "split",
  )
})

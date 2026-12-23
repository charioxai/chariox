import assert from "node:assert/strict"
import test from "node:test"
import type { WorkflowPublicationDefinition } from "@chariox/kernel-client/kernel-types"
import { publicationConfigFromKernelRecord, publicationConfigFromPackage } from "./publication-config.js"
import type { WorkflowPublicationPackage, WorkflowPublicationSnapshot } from "./publication-types.js"

test("publicationConfigFromKernelRecord drops non-positive/non-finite timeouts and guards malformed methods", () => {
  const record = {
    id: "pub-1",
    session_id: "sess-1",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    transport: "human_http",
    sync_timeout_ms: Number.NaN,
    poll_ms: -5,
    methods: [123, "post", "DELETE"] as unknown as string[],
  } as unknown as WorkflowPublicationDefinition

  const config = publicationConfigFromKernelRecord(record, "ws://127.0.0.1:43118")
  assert.equal(config.sync_timeout_ms, undefined)
  assert.equal(config.poll_ms, undefined)
  assert.deepEqual(config.methods, ["POST"])

  const badMethodsRecord = { ...record, methods: "POST" as unknown as string[], sync_timeout_ms: 5000, poll_ms: 250 }
  const fallbackConfig = publicationConfigFromKernelRecord(badMethodsRecord, "ws://127.0.0.1:43118")
  assert.equal(fallbackConfig.sync_timeout_ms, 5000)
  assert.equal(fallbackConfig.poll_ms, 250)
  assert.deepEqual(fallbackConfig.methods, ["GET", "POST"])
})

test("publicationConfigFromPackage rejects non-object trace_exposure.nodes and drops invalid hook timeouts", () => {
  const snapshot = {
    schema_version: 1,
    source_session: { id: "sess-1", workspace_id: "/tmp/ws" },
    workflow: { id: "wf-1", nodes: [{ id: "n1", agent_id: "a1" }] },
    agents: [{ id: "a1", alias: "worker" }],
  } as unknown as WorkflowPublicationSnapshot

  const badPkg = {
    schema_version: 1,
    publication_id: "pub-1",
    workflow_id: "wf-1",
    hooks: [{
      id: "h1",
      transport: "human_http",
      endpoint_id: "ep-1",
      trace_exposure: { nodes: ["n1"] } as unknown as Record<string, unknown>,
    }],
  } as unknown as WorkflowPublicationPackage

  assert.throws(
    () => publicationConfigFromPackage(badPkg, snapshot, "ws://127.0.0.1:43118"),
    /trace_exposure\.nodes must be an object/,
  )

  const pkgWithInvalidTimeouts = {
    ...badPkg,
    hooks: [{
      id: "h1",
      transport: "human_http",
      endpoint_id: "ep-1",
      sync_timeout_ms: 0,
      poll_ms: Number.POSITIVE_INFINITY,
    }],
  } as unknown as WorkflowPublicationPackage
  const config = publicationConfigFromPackage(pkgWithInvalidTimeouts, snapshot, "ws://127.0.0.1:43118")
  assert.equal(config.sync_timeout_ms, undefined)
  assert.equal(config.poll_ms, undefined)
})

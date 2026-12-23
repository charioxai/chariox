import assert from "node:assert/strict"
import { existsSync, mkdtempSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import {
  acquireAgentAppReplica,
  clearAgentAppReplicaPoolsForTests,
  trackAgentAppReplicaInvocation,
} from "./publication-agent-app-replicas.js"
import { validateAgentAppConfig } from "./publication-agent-app-schema.js"
import { publicationCloudOperationalFields } from "./publication-cloud-operational-status.js"
import type { WorkflowPublicationConfig } from "./publication-types.js"

test("validateAgentAppConfig rejects absolute public_dir, root-escaping path patterns, and dot action ids", () => {
  assert.throws(
    () => validateAgentAppConfig({ enabled: true, assets: { public_dir: "/etc" } }),
    /must stay inside the package/,
  )
  assert.throws(
    () => validateAgentAppConfig({
      enabled: true,
      assets: { public_dir: "public" },
      actions: { "..": { transport: { kind: "http", method: "POST" } } },
    }),
    /action id \.\. is invalid/,
  )
  assert.throws(
    () => validateAgentAppConfig({
      enabled: true,
      assets: { public_dir: "public" },
      routes: [{
        path: "/app",
        manipulation: { allowed_paths: ["/../secret"] },
      }],
    }),
    /invalid app path pattern/,
  )
})

test("agent-app replicas prevent .. state path escape and Infinity timeout 1ms wraparound", async () => {
  const dir = mkdtempSync(join(tmpdir(), "brfid-rep-guards-"))
  const prevStateDir = process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR
  process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR = dir
  clearAgentAppReplicaPoolsForTests()
  try {
    const pub: WorkflowPublicationConfig = {
      publication_id: "..",
      session_id: "sess-1",
      workflow_ref: "wf-1",
      endpoint_ref: "ep-1",
      agent_app: {
        enabled: true,
        replicas: { count: 1, timeout_ms: Number.POSITIVE_INFINITY },
      },
    }
    const lease = acquireAgentAppReplica(pub, "caller-1")
    assert.ok(lease)
    // Must not escape into dir/replicas.json; must stay under dir/agent-app/publication/replicas.json.
    assert.equal(existsSync(join(dir, "replicas.json")), false)
    assert.equal(existsSync(join(dir, "agent-app", "publication", "replicas.json")), true)

    let released = false
    const origRelease = lease.release
    lease.release = () => { released = true; origRelease() }
    trackAgentAppReplicaInvocation(pub, "req-1", lease)
    await new Promise((r) => setTimeout(r, 25))
    assert.equal(released, false, "Infinity timeout_ms must not wrap around to 1ms")
    lease.release()
  } finally {
    clearAgentAppReplicaPoolsForTests()
    if (prevStateDir === undefined) delete process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR
    else process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR = prevStateDir
    rmSync(dir, { recursive: true, force: true })
  }
})

test("publicationCloudOperationalFields ignores inherited prototype properties", () => {
  const inheritedStatus = Object.create({ queue_depth: 9, recent_runs: [{ id: "proto-run" }] })
  assert.deepEqual(publicationCloudOperationalFields(inheritedStatus), {})
})

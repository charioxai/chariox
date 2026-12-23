import assert from "node:assert/strict"
import { mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import type { AgentInstance, RuntimeSession } from "./kernel-types.js"
import { createDefaultShellContext } from "./shell-core.js"
import {
  formatHomeExtensionAuditEvents,
  formatRemoteExtensionSyncStatus,
} from "./shell-capability-format.js"
import { formatSessionRuntimeStatus } from "./shell-session-status-format.js"
import { executeWorkflowEventPublicationCommand } from "./shell-workflow-event-publication-command.js"
import {
  loadWorkflowPublicationBindingsPackage,
  setWorkflowPublicationBinding,
} from "./shell-workflow-publication-bindings.js"
import { writeWorkflowPublicationExportPackage } from "./shell-workflow-publication-export.js"

test("workflow publication bindings blocks path traversal and symlink escapes for default_bindings_path", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "chx-pub-bind-guard-"))
  const outside = await mkdtemp(join(tmpdir(), "chx-pub-bind-outside-"))
  t.after(() => Promise.all([
    rm(root, { recursive: true, force: true }),
    rm(outside, { recursive: true, force: true }),
  ]))

  const victim = join(outside, "victim.json")
  await writeFile(victim, "ORIGINAL")
  await writeFile(join(root, "workflow.snapshot.json"), JSON.stringify({
    workflow: { id: "wf-1", nodes: [] },
    agents: [{ id: "a1", provider: "codex" }],
  }))

  // 1. Lexical traversal outside package directory
  await writeFile(join(root, "publication.json"), JSON.stringify({
    default_bindings_path: "../victim.json",
  }))
  await assert.rejects(
    setWorkflowPublicationBinding(root, "a1", { provider: "codex" }),
    /must stay inside the package directory/,
  )

  // 2. Symlink pointing outside package directory
  await symlink(victim, join(root, "bindings.local.json"))
  await writeFile(join(root, "publication.json"), JSON.stringify({
    default_bindings_path: "bindings.local.json",
  }))
  await assert.rejects(
    loadWorkflowPublicationBindingsPackage(root),
    /must stay inside the package directory/,
  )
  assert.equal(await readFile(victim, "utf8"), "ORIGINAL")
})

test("writeWorkflowPublicationExportPackage blocks symlink directory and symlink file escapes", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "chx-pub-export-guard-"))
  const outside = await mkdtemp(join(tmpdir(), "chx-pub-export-outside-"))
  t.after(() => Promise.all([
    rm(root, { recursive: true, force: true }),
    rm(outside, { recursive: true, force: true }),
  ]))

  await symlink(outside, join(root, "sub"))
  await assert.rejects(
    writeWorkflowPublicationExportPackage(root, [{
      path: "sub/escape.txt",
      content_base64: Buffer.from("boom").toString("base64"),
      executable: false,
    }]),
    /escapes output directory/,
  )

  const outsideTarget = join(outside, "target.txt")
  await writeFile(outsideTarget, "SAFE")
  await symlink(outsideTarget, join(root, "direct.txt"))
  await assert.rejects(
    writeWorkflowPublicationExportPackage(root, [{
      path: "direct.txt",
      content_base64: Buffer.from("boom").toString("base64"),
      executable: false,
    }]),
    /escapes output directory/,
  )
  assert.equal(await readFile(outsideTarget, "utf8"), "SAFE")
})

test("workflow event publication command rejects partial-digit limits, missing flag values, and inherited variants", async () => {
  const context = { ...createDefaultShellContext(), sessionId: "session-1" }
  const client = { send: async () => ({}) }

  const badLimit = await executeWorkflowEventPublicationCommand(["catalog", "--limit", "5abc"], context, client)
  assert.equal(badLimit.ok, false)
  assert.match(badLimit.message ?? "", /--limit must be between 1 and 50/)

  const missingCat = await executeWorkflowEventPublicationCommand(["catalog", "--category", "--limit", "5"], context, client)
  assert.equal(missingCat.ok, false)
  assert.match(missingCat.message ?? "", /--category requires a value/)

  await assert.rejects(
    executeWorkflowEventPublicationCommand(["status"], context, {
      send: async () => Object.create({ EventDeliveryStatus: { status: { configured: true } } }),
    }),
    /expected EventDeliveryStatus/,
  )
})

test("shell capability and session status formatters handle non-finite timestamps and malformed fields", () => {
  const agent: AgentInstance = {
    id: "a1",
    agent_ref: "a1",
    session_id: "s1",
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
    remote_execution: {
      worker_machine_id: "m1",
      worker_kernel_id: "k1",
      execution_lease_id: "l1",
      leased_agent_id: "la1",
    },
    remote_extension_manifest_sync: {
      state: "synced",
      last_synced_at_ms: Number.POSITIVE_INFINITY,
      last_attempted_at_ms: Number.NaN,
    },
  }
  const syncText = formatRemoteExtensionSyncStatus(agent)
  assert.equal(syncText.includes("last synced:"), false)
  assert.equal(syncText.includes("last attempted:"), false)

  const auditText = formatHomeExtensionAuditEvents([{ kind: "ext.call", timestamp_ms: Number.NaN, payload: {} }])
  assert.match(auditText, /^unknown-time ext\.call/)

  const statusText = formatSessionRuntimeStatus({
    id: "s1",
    project_id: "p1",
    alias: null,
    workspace_id: "ws-1",
    worktree_id: "/tmp",
    created_at_ms: 1,
    status: "active",
    active_provider_run_id: null,
    connected_cli_count: Number.NaN,
    active_prompt: null,
    queued_prompts: [],
    focused_agent_id: null,
    agents: null as unknown as RuntimeSession["agents"],
    config_state: { version: 1, values: {} },
  })
  assert.match(statusText, /attachments: 0/)
})

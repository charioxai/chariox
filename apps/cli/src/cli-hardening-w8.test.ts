import assert from "node:assert/strict"
import test from "node:test"

import type { SkillsV2Response } from "@chariox/kernel-client/kernel-types-skills-v2"
import type { CloudControlProfile as RelayCloudProfile } from "./cloud-control-auth.js"
import {
  getDeploymentProject,
  listDeploymentProjects,
  waitForDeploymentCredentialEnrollment,
} from "./deployed-workflow-api.js"
import type { LocalIpcClient } from "./ipc.js"
import {
  extractCodexThreadId,
  isCodexKernelInitialize,
  parseCodexJsonRpcMessage,
} from "./native-tui/codex-json-rpc.js"
import { resolveActiveNativePermissionInteraction } from "./native-tui/native-permission-interaction.js"
import { nativeSkillCatalog, projectCodexSkillList } from "./native-tui/skills-v2.js"
import { prepareTranscriptMarkdown } from "./transcript-rich-markdown.js"

const testProfile: RelayCloudProfile = {
  apiUrl: "https://cloud.example.test/",
  email: "user@example.test",
  accountId: "account-1",
  userId: "user-1",
  accountSlug: "account",
  realmId: "realm-1",
  relayUrl: "wss://relay.example.test",
  issuerId: "issuer-1",
  cloudSessionToken: "session-token",
}

test("codex-json-rpc rejects non-object JSON payloads and null messages safely", () => {
  assert.equal(parseCodexJsonRpcMessage("null"), null)
  assert.equal(parseCodexJsonRpcMessage("[]"), null)
  assert.equal(parseCodexJsonRpcMessage("123"), null)
  assert.equal(parseCodexJsonRpcMessage('"hello"'), null)
  assert.equal(isCodexKernelInitialize(null as unknown as Record<string, unknown>), false)
  assert.equal(extractCodexThreadId(null as unknown as Record<string, unknown>), null)
  assert.equal(
    extractCodexThreadId({ result: { thread: Object.create({ id: "proto-id" }) } }),
    null,
  )
})

test("resolveActiveNativePermissionInteraction rejects null/primitive IPC responses with structured errors instead of TypeError", async () => {
  const nullClient = {
    send: async () => null,
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => resolveActiveNativePermissionInteraction(nullClient, "session-1", "agent-1", "approve"),
    /expected SessionState response/,
  )

  const protoClient = {
    send: async () => Object.create({ SessionState: { session: {} } }),
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => resolveActiveNativePermissionInteraction(protoClient, "session-1", "agent-1", "approve"),
    /expected SessionState response/,
  )
})

test("skills-v2 guards null IPC responses and malformed Codex skill inventory entries", async () => {
  const nullStateClient = {
    send: async () => null,
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => nativeSkillCatalog(nullStateClient, "session-1", "agent-1"),
    /kernel did not return native skill session context/,
  )

  const catalog: Extract<SkillsV2Response, { kind: "catalog" }> = {
    kind: "catalog",
    revision: 1,
    skills: [{
      skill: {
        id: "skill-review",
        name: "review",
        scope: { kind: "chariox" },
        package_id: null,
        description: "Review",
        short_description: null,
        default_state: "auto",
        state_override: null,
        digest: "a".repeat(64),
        declared_version: null,
        files: [],
        compatibility_notes: [],
        provenance: {
          kind: "content",
          source_machine: null,
          locator: null,
          source_revision: null,
          provider: null,
          account_profile: null,
          installed_at_ms: 1,
          updated_at_ms: 1,
        },
      },
      effective_state: "auto",
      project_override: null,
      delivery: { kind: "chariox" },
      also_in_provider: null,
    }],
    packages: [],
    native: [],
    metadata_budget_percent: 1,
  }

  assert.throws(
    () => projectCodexSkillList(null as unknown as Record<string, unknown>, catalog),
    /Codex skills\/list response has no cwd inventory/,
  )

  const projected = projectCodexSkillList(
    { data: [null, { cwd: "/work", skills: [null, { name: "other" }] }] },
    catalog,
  ) as { data: unknown[] }
  assert.equal(projected.data.length, 2)
  const validEntry = projected.data[1] as { skills: Array<Record<string, unknown> | null> }
  assert.ok(validEntry.skills.some((s) => s && s.name === "review"))
})

test("transcript-rich-markdown clamps malformed inline base64 byte sizes and preserves clickable http(s) image links", () => {
  const tiny = prepareTranscriptMarkdown("![dot](data:image/png;base64,=)")
  assert.equal(tiny, "▣ image: dot · png 0 B (inline; open in the web app)")

  const cred = prepareTranscriptMarkdown("![logo](https://alice:secret@cdn.example.test/logo.png)")
  assert.equal(
    cred,
    "[▣ image: logo · logo.png · cdn.example.test · size unknown (open link)](https://alice:secret@cdn.example.test/logo.png)",
  )
})

test("deployed-workflow-api rejects non-object 200 JSON, blank path IDs, and NaN/Infinity polling options", async () => {
  const originalFetch = globalThis.fetch
  let calls = 0
  globalThis.fetch = async () => {
    calls += 1
    return new Response(JSON.stringify("not-an-object"), {
      status: 200,
      headers: { "content-type": "application/json" },
    })
  }
  try {
    await assert.rejects(
      () => listDeploymentProjects(testProfile),
      /deployed workflow request returned invalid JSON object HTTP 200/,
    )

    await assert.rejects(
      () => getDeploymentProject(testProfile, "   "),
      /deployment project id is required/,
    )

    calls = 0
    globalThis.fetch = async () => {
      calls += 1
      return new Response(JSON.stringify({
        enrollment: {
          id: "enr-1",
          profileId: "prof-1",
          targetVersion: 1,
          mode: "runner_seeded",
          status: "ready",
        },
      }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }
    const polled = await waitForDeploymentCredentialEnrollment(testProfile, "prof-1", {
      intervalMs: Number.NaN,
      maxAttempts: Number.NaN,
    })
    assert.equal(calls, 1)
    assert.equal(polled.enrollment?.id, "enr-1")
  } finally {
    globalThis.fetch = originalFetch
  }
})

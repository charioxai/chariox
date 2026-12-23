import assert from "node:assert/strict"
import test from "node:test"

import type { CloudControlProfile as RelayCloudProfile } from "./cloud-control-auth.js"
import type { SliceRecord, WorkflowDefinition } from "./cli-types.js"
import {
  getDeploymentProject,
  listDeploymentCredentialProfiles,
  waitForDeploymentCredentialEnrollment,
} from "./deployed-workflow-api.js"
import { executeDeploymentAudienceCommand } from "./deployed-workflow-audience-command.js"
import { executeDeploymentSetupCommand } from "./deployed-workflow-setup-command.js"
import { handleSliceSlashCommand, type SliceCommandHandlerDeps } from "./slice-command-handlers.js"
import { workflowsWithDesignOp } from "./workflow-design-op-state.js"

const testProfile: RelayCloudProfile = {
  apiUrl: "https://cloud.example.test",
  email: "user@example.test",
  accountId: "account-1",
  userId: "user-1",
  accountSlug: "account",
  realmId: "realm-1",
  relayUrl: "wss://relay.example.test",
  issuerId: "issuer-1",
  cloudSessionToken: "session-token",
}

test("deployed-workflow-api rejects blank IDs, non-array profiles, non-object JSON, and NaN poll bounds", async () => {
  await assert.rejects(getDeploymentProject(testProfile, "   "), /project id is required/)

  const originalFetch = globalThis.fetch
  let polls = 0
  try {
    globalThis.fetch = async (input) => {
      const url = String(input)
      if (url.includes("/enrollment")) {
        polls += 1
        return new Response(JSON.stringify({
          enrollment: {
            id: "enr-1",
            mode: "runner_seeded",
            status: "ready",
            instructions: null,
            verificationUrl: null,
            userCode: null,
          },
        }), { status: 200, headers: { "content-type": "application/json" } })
      }
      if (url.includes("/deployment-credentials")) {
        return new Response(JSON.stringify({ profiles: "bad" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        })
      }
      return new Response(JSON.stringify(["not-an-object"]), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    }

    await assert.rejects(listDeploymentCredentialProfiles(testProfile), /malformed credential profiles/)
    await assert.rejects(getDeploymentProject(testProfile, "proj-1"), /invalid JSON object HTTP 200/)

    // NaN maxAttempts/intervalMs must normalize to defaults instead of running 0 attempts
    const polled = await waitForDeploymentCredentialEnrollment(testProfile, "prof-1", {
      intervalMs: Number.NaN,
      maxAttempts: Number.NaN,
    })
    assert.equal(polls, 1)
    assert.equal(polled.enrollment?.id, "enr-1")
  } finally {
    globalThis.fetch = originalFetch
  }
})

test("deployed-workflow audience and setup commands reject trailing args and private JWKs", async () => {
  await assert.rejects(
    executeDeploymentAudienceCommand(testProfile, ["show", "proj-1", "env-1", "extra"]),
    /usage: deployments audience/,
  )
  await assert.rejects(
    executeDeploymentAudienceCommand(testProfile, ["grant", "revoke", "proj-1", "env-1", "g-1", "extra"]),
    /usage: deployments audience/,
  )
  await assert.rejects(
    executeDeploymentAudienceCommand(testProfile, [
      "jwt", "create", "proj-1", "env-1", "PrivateKeyReject",
      "--issuer", "https://issuer.test",
      "--audience", "app",
      "--jwks-json", JSON.stringify({ keys: [{ kty: "OKP", crv: "Ed25519", x: "pub", d: "private-secret" }] }),
      "--roles", "invoke",
    ]),
    /public keys only/,
  )
  await assert.rejects(
    executeDeploymentAudienceCommand(testProfile, [
      "webhook", "create", "proj-1", "env-1", "DupReplay",
      "--roles", "invoke",
      "--replay-seconds", "60",
      "--replay-seconds", "120",
    ]),
    /usage: deployments audience/,
  )
  await assert.rejects(
    executeDeploymentSetupCommand(testProfile, ["list", "extra"]),
    /usage:/,
  )
  await assert.rejects(
    executeDeploymentSetupCommand(testProfile, ["show", "setup-1", "extra"]),
    /usage:/,
  )
})

test("slice-command-handlers rejects partial-digit limits, trailing args, malformed timestamps, and auth arg errors before IPC", async () => {
  const footers: string[] = []
  const notices: string[] = []
  let listCalled = 0
  const slice: SliceRecord = {
    id: "slice-1",
    name: "dev",
    status: "running",
    backend: "local_docker",
    os: "linux",
    worker_kernel_ref: "wk-1",
    owner_kernel_id: "k-1",
    owner_machine_id: "m-1",
    created_at_ms: 1,
    updated_at_ms: 1,
  }
  const deps: SliceCommandHandlerDeps = {
    focusedAgentId: () => "agent-1",
    resolveSessionAgent: () => ({ agent: null }),
    currentWorkspaceTarget: () => "/ws",
    currentWorktreeTarget: () => "/wt",
    appendNotice: (text) => notices.push(text),
    flashFooter: (message, tone) => footers.push(`${tone}:${message}`),
    listSlices: async () => {
      listCalled += 1
      return [slice]
    },
    getSlice: async () => slice,
    getSliceLogs: async () => ({ slice, entries: [] }),
    listSliceAudit: async () => [{
      kind: "slice.audit",
      timestamp_ms: Number.POSITIVE_INFINITY,
      payload: { action: "start", outcome: "ok", slice_id: "slice-1" },
    }],
    getSliceStateStatus: async () => ({
      slice,
      state: {
        id: "st-1",
        slice_name: "dev",
        source_slice_id: "slice-1",
        backend: "local_docker",
        os: "linux",
        image_ref: "img:1",
        home_archive_path: "/tmp/h.tar",
        created_at_ms: 1,
        updated_at_ms: Number.NaN,
      },
    }),
    importSliceProviderAuth: async () => {
      throw new Error("should not reach importSliceProviderAuth")
    },
  }

  const sliceCmd = (...args: string[]) => ({ kind: "slice" as const, raw: `/slice ${args.join(" ")}`, args })
  await handleSliceSlashCommand(deps, sliceCmd("logs", "--tail", "10abc"))
  await handleSliceSlashCommand(deps, sliceCmd("audit", "--limit", "5xyz"))
  await handleSliceSlashCommand(deps, sliceCmd("list", "extra"))
  await handleSliceSlashCommand(deps, sliceCmd("stop", "dev", "--force"))
  await handleSliceSlashCommand(deps, sliceCmd("delete", "dev", "extra"))
  await handleSliceSlashCommand(deps, sliceCmd("auth", "import"))
  assert.equal(listCalled, 0)
  assert.equal(footers.length, 6)
  assert.equal(footers.every((f) => f.startsWith("error:")), true)

  // Non-finite timestamps must not throw RangeError
  await handleSliceSlashCommand(deps, sliceCmd("audit", "dev"))
  await handleSliceSlashCommand(deps, sliceCmd("state", "dev"))
  assert.match(notices[0] ?? "", /unknown-time/)
  assert.match(notices[1] ?? "", /state=st-1/)
})

test("workflow-design-op-state ignores non-finite positions and invalid max_concurrent values", () => {
  const created = workflowsWithDesignOp([], {
    kind: "workflow_create",
    workflow: { id: "wf-1", max_concurrent: Number.NaN },
  })
  assert.equal(created[0]?.max_concurrent, undefined)

  const initial: WorkflowDefinition[] = [{
    id: "wf-1",
    alias: null,
    max_concurrent: 3,
    archived_at_ms: Number.NaN,
    nodes: [{ id: "n-1", agent_id: "a-1", public_label: "a-1" }],
    edges: [],
    endpoints: [],
    canvas_layout: {
      version: 1,
      revision: Number.NaN,
      coordinate_space: "workflow-canvas-v1",
      nodes: { "n-1": { x: 10, y: 20 } },
      endpoints: {},
      exits: {},
      edges: {},
    },
  }]

  const badConcurrency = workflowsWithDesignOp(initial, {
    kind: "workflow_update",
    workflow_id: "wf-1",
    patch: { max_concurrent: 0 },
  })
  assert.equal(badConcurrency[0]?.max_concurrent, 3)

  const badMove = workflowsWithDesignOp(initial, {
    kind: "node_move",
    workflow_id: "wf-1",
    node_id: "n-1",
    position: { x: Number.NaN, y: 50 },
  })
  assert.deepEqual(badMove[0]?.canvas_layout?.nodes?.["n-1"], { x: 10, y: 20 })

  const goodMove = workflowsWithDesignOp(initial, {
    kind: "node_move",
    workflow_id: "wf-1",
    node_id: "n-1",
    position: { x: 40, y: 50 },
  })
  assert.equal(goodMove[0]?.canvas_layout?.revision, 1)

  const archived = workflowsWithDesignOp(initial, {
    kind: "workflow_archive",
    workflow_id: "wf-1",
    archived: true,
  })
  assert.equal(Number.isFinite(archived[0]?.archived_at_ms), true)
})

import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import {
  clearAgentAppEffectStoresForTests,
  registerAgentAppWorkflowRunEffects,
  rememberAgentAppInvocationRoute,
  resolveAgentAppEffectAsset,
} from "./publication-agent-app-effects.js"
import { resolvePublicationProviderModelBindings } from "./publication-bindings.js"
import {
  appendCloudPublicationDeploymentLogs,
  registerCloudPublicationDeploymentBackend,
} from "./publication-cloud-deployment.js"
import {
  findWorkflowRunByInvocationRequestId,
  waitForWorkflowRunByInvocationRequestId,
} from "./publication-run-correlation.js"
import type {
  KernelLookupClient,
  WorkflowPublicationConfig,
  WorkflowPublicationSnapshot,
  WorkflowRun,
} from "./publication-types.js"

test("publication-agent-app-effects blocks trailing-slash protected_paths bypass, rejects .. traversal segments, allows v1..v2.js filenames, and prevents .. publication_id state escape", async (t) => {
  const stateRoot = await mkdtemp(join(tmpdir(), "chariox-effects-hardening-"))
  const prevStateDir = process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR
  process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR = stateRoot
  clearAgentAppEffectStoresForTests()
  t.after(async () => {
    clearAgentAppEffectStoresForTests()
    if (prevStateDir === undefined) delete process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR
    else process.env.CHARIOX_PUBLICATION_RUNTIME_STATE_DIR = prevStateDir
    await rm(stateRoot, { recursive: true, force: true })
  })

  const pub: WorkflowPublicationConfig = {
    publication_id: "..",
    workflow_id: "wf-1",
    session_id: "sess-1",
    agent_app: {
      enabled: true,
      routes: [
        {
          id: "r1",
          route: "/",
          manipulation: {
            level: "overlay",
            scope: "session",
            protected_paths: ["/admin"],
          },
        },
      ],
    },
  } as unknown as WorkflowPublicationConfig

  rememberAgentAppInvocationRoute(pub, "req-1", pub.agent_app!.routes![0]!, { sessionKey: "s1" })
  // Must NOT escape <stateRoot>/agent-app/ into <stateRoot>/effects.json!
  assert.equal(existsSync(join(stateRoot, "effects.json")), false, "publication_id='..' must not escape agent-app state dir")

  const run: WorkflowRun = {
    id: "run-1",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    status: "Completed",
    final_output: {
      message: JSON.stringify({
        effects: {
          overlay: [
            { path: "/admin/", mime_type: "text/html", content: "pwned-trailing-slash" },
            { path: "../../etc/passwd", mime_type: "text/plain", content: "pwned-traversal" },
            { path: "/assets/v1..v2.js", mime_type: "application/javascript", content: "console.log('ok')" },
          ],
        },
      }),
    },
  } as unknown as WorkflowRun

  registerAgentAppWorkflowRunEffects(pub, run, "req-1")
  assert.equal(resolveAgentAppEffectAsset(pub, "/admin/", { sessionKey: "s1" }), null, "trailing slash must not bypass protected_paths")
  assert.equal(resolveAgentAppEffectAsset(pub, "/admin", { sessionKey: "s1" }), null, "protected /admin must remain blocked")
  assert.equal(resolveAgentAppEffectAsset(pub, "/etc/passwd", { sessionKey: "s1" }), null, ".. traversal must be rejected, not collapsed to /etc/passwd")
  const legit = resolveAgentAppEffectAsset(pub, "/assets/v1..v2.js", { sessionKey: "s1" })
  assert.equal(legit?.content, "console.log('ok')", "valid filename containing '..' inside a segment must remain allowed")
})

test("publication-cloud-deployment attaches AbortSignal timeout to log appends, tolerates corrupt daemon/config.json, and rejects invalid apiUrl", async (t) => {
  const seenSignals: (AbortSignal | null | undefined)[] = []
  const fakeFetch: typeof fetch = async (_url, init) => {
    seenSignals.push(init?.signal)
    return new Response(JSON.stringify({ ok: true }), { status: 200 })
  }

  await appendCloudPublicationDeploymentLogs({
    deploymentId: "dep-1",
    runnerKey: "rk-1",
    profile: { apiUrl: "https://cloud.example/", accountId: "acc-1" },
    entries: [{ message: "hello" }],
    fetch: fakeFetch,
  })
  await appendCloudPublicationDeploymentLogs({
    deploymentId: "dep-1",
    runnerKey: null,
    profile: { apiUrl: "https://cloud.example/", accountId: "acc-1", cloudSessionToken: "tok" },
    entries: [{ message: "hello-2" }],
    fetch: fakeFetch,
  })
  assert.equal(seenSignals.length, 2)
  assert.ok(seenSignals[0] instanceof AbortSignal, "runnerKey log append must set an AbortSignal timeout")
  assert.ok(seenSignals[1] instanceof AbortSignal, "profile log append must set an AbortSignal timeout")

  // Invalid / non-http(s) apiUrl must fail loudly before fetch
  await assert.rejects(
    () => appendCloudPublicationDeploymentLogs({
      deploymentId: "dep-1",
      runnerKey: "rk-1",
      profile: { apiUrl: "ftp://evil.example", accountId: "acc-1" },
      entries: [{ message: "x" }],
      fetch: fakeFetch,
    }),
    /apiUrl|http/i,
  )

  // Corrupt or JSON-null daemon/config.json must return false instead of throwing SyntaxError/TypeError
  const fakeHome = await mkdtemp(join(tmpdir(), "chariox-corrupt-cloud-cfg-"))
  const prevHome = process.env.CHARIOX_HOME
  const prevApi = process.env.CHARIOX_PUBLICATION_CLOUD_API_URL
  const prevAcc = process.env.CHARIOX_PUBLICATION_CLOUD_ACCOUNT_ID
  process.env.CHARIOX_HOME = fakeHome
  delete process.env.CHARIOX_PUBLICATION_CLOUD_API_URL
  delete process.env.CHARIOX_PUBLICATION_CLOUD_ACCOUNT_ID
  t.after(async () => {
    if (prevHome === undefined) delete process.env.CHARIOX_HOME
    else process.env.CHARIOX_HOME = prevHome
    if (prevApi !== undefined) process.env.CHARIOX_PUBLICATION_CLOUD_API_URL = prevApi
    if (prevAcc !== undefined) process.env.CHARIOX_PUBLICATION_CLOUD_ACCOUNT_ID = prevAcc
    await rm(fakeHome, { recursive: true, force: true })
  })
  await mkdir(join(fakeHome, "daemon"), { recursive: true })
  await writeFile(join(fakeHome, "daemon", "config.json"), "{corrupt-json", "utf8")
  const ok1 = await registerCloudPublicationDeploymentBackend({
    deploymentId: "dep-1",
    publication: { publication_id: "p1", workflow_id: "w1", session_id: "s1", workflow_ref: "w1", endpoint_ref: "e1" } as WorkflowPublicationConfig,
    localUrl: "http://127.0.0.1:43111",
    fetch: fakeFetch,
  })
  assert.equal(ok1, false)
  await writeFile(join(fakeHome, "daemon", "config.json"), "null", "utf8")
  const ok2 = await registerCloudPublicationDeploymentBackend({
    deploymentId: "dep-1",
    publication: { publication_id: "p1", workflow_id: "w1", session_id: "s1", workflow_ref: "w1", endpoint_ref: "e1" } as WorkflowPublicationConfig,
    localUrl: "http://127.0.0.1:43111",
    fetch: fakeFetch,
  })
  assert.equal(ok2, false)
})

test("publication-run-correlation guards non-finite/zero pollMs & timeoutMs and rejects empty invocation requestId match", async () => {
  const pub: WorkflowPublicationConfig = {
    publication_id: "pub-1",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    endpoint_ref: "ep-1",
    session_id: "sess-1",
    workflow_ref: "wf-1",
    sync_timeout_ms: 100,
  } as unknown as WorkflowPublicationConfig

  // 1. Empty requestId must never match a workflow run whose invocation_id is empty
  const emptyClient: KernelLookupClient = {
    send: async () => ({
      WorkflowRunsListed: {
        workflow_runs: [{
          id: "run-empty",
          workflow_id: "wf-1",
          endpoint_id: "ep-1",
          status: "Completed",
          publication_invocation: { invocation_id: "", publication_id: "pub-1", endpoint_id: "ep-1", caller: { type: "anonymous" } },
        }],
      },
    }),
  }
  const matched = await findWorkflowRunByInvocationRequestId(emptyClient, pub, "")
  assert.equal(matched, null, "empty requestId must not match an empty invocation_id")

  // 2. pollMs: 0 must NOT spin dozens of times within 25ms
  let calls = 0
  const spinClient: KernelLookupClient = {
    send: async () => {
      calls++
      return { WorkflowRunsListed: { workflow_runs: [] } }
    },
  }
  await waitForWorkflowRunByInvocationRequestId(spinClient, pub, "req-missing", { timeoutMs: 25, pollMs: 0 })
  assert.ok(calls <= 2, `pollMs: 0 spun ${calls} times in 25ms instead of clamping to safe default`)

  // 3. timeoutMs: NaN must not silently skip polling altogether (0 calls)
  let nanCalls = 0
  const nanClient: KernelLookupClient = {
    send: async () => {
      nanCalls++
      return {
        WorkflowRunsListed: {
          workflow_runs: [{
            id: "run-found",
            workflow_id: "wf-1",
            endpoint_id: "ep-1",
            status: "Completed",
            publication_invocation: { invocation_id: "req-ok", publication_id: "pub-1", endpoint_id: "ep-1", caller: { type: "anonymous" } },
          }],
        },
      }
    },
  }
  const found = await waitForWorkflowRunByInvocationRequestId(nanClient, pub, "req-ok", { timeoutMs: Number.NaN, pollMs: 10 })
  assert.equal(nanCalls, 1, "timeoutMs: NaN must fall back to default timeout and still poll")
  assert.equal(found?.id, "run-found")
})

test("publication-bindings rejects null/non-object bindings.json and non-array provider_model_overrides with clear schema errors", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-bindings-hardening-"))
  t.after(async () => { await rm(dir, { recursive: true, force: true }) })
  const bindingsPath = join(dir, "bindings.json")
  const snapshot: WorkflowPublicationSnapshot = {
    workflow: { id: "wf-1", nodes: [{ id: "n1", agent_id: "a1" }] },
    agents: [{ id: "a1", provider: "codex", model: "gpt-5.4" }],
  } as unknown as WorkflowPublicationSnapshot
  const client: KernelLookupClient = {
    send: async () => ({ ProviderCatalog: { catalog: { all: [{ id: "codex", models: { "gpt-5.4": {} } }] } } }),
  }

  await writeFile(bindingsPath, "null", "utf8")
  await assert.rejects(
    () => resolvePublicationProviderModelBindings(snapshot, bindingsPath, client, { promptReplacement: false }),
    /publication bindings/i,
  )

  await writeFile(bindingsPath, JSON.stringify({ schema_version: 1, provider_model_overrides: { bad: true } }), "utf8")
  await assert.rejects(
    () => resolvePublicationProviderModelBindings(snapshot, bindingsPath, client, { promptReplacement: false }),
    /provider_model_overrides/i,
  )
})

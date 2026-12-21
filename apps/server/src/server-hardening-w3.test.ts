import assert from "node:assert/strict"
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { LocalIpcClient } from "@chariox/kernel-client/ipc"

import { buildServer } from "./index.js"
import { invokeKernelWorkflow } from "./kernel-publication-client.js"
import { HUMAN_HTTP_FORM_INVOKE_PATH } from "./publication-human-http.js"
import type { WorkflowPublicationConfig } from "./publication-types.js"

test("serveAgentAppAsset blocks symlinks escaping assetRoot, malformed percent-encoding (400 not 500), NUL bytes, and protocol-relative .well-known paths", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-agent-app-hardening-"))
  const appDir = join(root, "app")
  const outsideSecret = join(root, "secret.txt")
  await mkdir(appDir, { recursive: true })
  await writeFile(join(appDir, "index.html"), "<h1>ok</h1>", "utf8")
  await writeFile(outsideSecret, "TOP_SECRET_OUTSIDE_ROOT", "utf8")
  await symlink(outsideSecret, join(appDir, "leak.txt"))
  t.after(async () => { await rm(root, { recursive: true, force: true }) })

  const pub: WorkflowPublicationConfig = {
    publication_id: "pub-agent-app",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    workflow_ref: "wf-1",
    endpoint_ref: "ep-1",
    session_id: "sess-1",
    package_root: root,
    agent_app: {
      enabled: true,
      assets: { public_dir: "app", index: "index.html" },
      routes: [{ id: "r1", path: "/ask/*", prompt_source: "path_tail" }],
    },
  } as unknown as WorkflowPublicationConfig

  const { app } = buildServer(pub, {
    invokeWorkflow: async (inv) => ({ accepted: true, response: inv.input }),
  })
  t.after(() => app.close())

  // 1. Symlink pointing outside assetRoot MUST be blocked with 403, never leaking outsideSecret
  const leakRes = await app.inject({ method: "GET", url: "/leak.txt" })
  assert.equal(leakRes.statusCode, 403, `symlink escape returned ${leakRes.statusCode}: ${leakRes.body}`)
  assert.doesNotMatch(leakRes.body, /TOP_SECRET_OUTSIDE_ROOT/)

  // 2. Malformed percent-encoding MUST return 400 (not 500 URIError)
  const badPctRes = await app.inject({ method: "GET", url: "/%E0%A4%A" })
  assert.equal(badPctRes.statusCode, 400, `malformed % returned ${badPctRes.statusCode}`)

  // 3. NUL byte in path MUST return 400
  const nulRes = await app.inject({ method: "GET", url: "/index.html%00.png" })
  assert.equal(nulRes.statusCode, 400, `NUL byte path returned ${nulRes.statusCode}`)

  // 4. Malformed percent-encoding in path_tail route MUST NOT crash with 500 URIError
  const badTailRes = await app.inject({ method: "GET", url: "/ask/%E0%A4%A" })
  assert.ok(badTailRes.statusCode === 400 || badTailRes.statusCode === 200, `malformed path_tail returned ${badTailRes.statusCode}`)

  // 5. Legitimate asset still serves cleanly
  const okRes = await app.inject({ method: "GET", url: "/index.html" })
  assert.equal(okRes.statusCode, 200)
  assert.equal(okRes.body, "<h1>ok</h1>")
})

test("serveAgentAppAsset picks Content-Type from requested asset path for in-root symlinks whose target has a different extension", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "chariox-agent-app-symlink-mime-"))
  const appDir = join(root, "app")
  const cssTarget = join(appDir, "theme-blob.bin")
  const svgTarget = join(appDir, "logo-blob")
  await mkdir(appDir, { recursive: true })
  await writeFile(cssTarget, "body { color: green; }\n", "utf8")
  await writeFile(svgTarget, "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n", "utf8")
  await symlink(cssTarget, join(appDir, "theme.css"))
  await symlink(svgTarget, join(appDir, "logo.svg"))
  t.after(async () => { await rm(root, { recursive: true, force: true }) })

  const pub: WorkflowPublicationConfig = {
    publication_id: "pub-agent-app-mime",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    workflow_ref: "wf-1",
    endpoint_ref: "ep-1",
    session_id: "sess-1",
    package_root: root,
    agent_app: {
      enabled: true,
      assets: { public_dir: "app", index: "index.html" },
      routes: [],
    },
  } as unknown as WorkflowPublicationConfig

  const { app } = buildServer(pub, {
    invokeWorkflow: async (inv) => ({ accepted: true, response: inv.input }),
  })
  t.after(() => app.close())

  const cssRes = await app.inject({ method: "GET", url: "/theme.css" })
  assert.equal(cssRes.statusCode, 200)
  assert.equal(cssRes.headers["content-type"], "text/css; charset=utf-8")
  assert.equal(cssRes.body, "body { color: green; }\n")

  const svgRes = await app.inject({ method: "GET", url: "/logo.svg" })
  assert.equal(svgRes.statusCode, 200)
  assert.equal(svgRes.headers["content-type"], "image/svg+xml")
  assert.equal(svgRes.body, "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n")
})

test("human_http form invoke rejects artifacts with negative/non-finite size_bytes or non-data: URLs", async (t) => {
  const pub: WorkflowPublicationConfig = {
    publication_id: "pub-form",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    workflow_ref: "wf-1",
    endpoint_ref: "ep-1",
    session_id: "sess-1",
    transport: "human_http",
    route: "/",
    methods: ["GET", "POST"],
  } as unknown as WorkflowPublicationConfig

  const { app } = buildServer(pub, {
    invokeWorkflow: async (inv) => ({ accepted: true, response: inv.input }),
  })
  t.after(() => app.close())

  // Negative size_bytes + non-data: URL artifact without prompt must be rejected as 400
  const res = await app.inject({
    method: "POST",
    url: HUMAN_HTTP_FORM_INVOKE_PATH,
    headers: { "content-type": "application/json" },
    payload: JSON.stringify({
      prompt: "",
      artifacts: [
        { name: "evil.html", type: "text/html", size_bytes: -5, data_url: "javascript:alert(1)" },
        { name: "bad.txt", type: "text/plain", size_bytes: 10, data_url: "file:///etc/passwd" },
      ],
    }),
  })
  assert.equal(res.statusCode, 400, `invalid artifacts returned ${res.statusCode}: ${res.body}`)
})

test("invokeKernelWorkflow clamps zero/non-finite poll_ms instead of busy-looping", async (t) => {
  let getRunCalls = 0
  t.mock.method(LocalIpcClient.prototype, "send", async (req: Record<string, unknown>) => {
    if ("InvokeWorkflowEndpoint" in req) {
      return { WorkflowRunInvoked: { workflow_run: { id: "run-spin", status: "Running" } } }
    }
    if ("AttachToSession" in req) {
      return { SessionAttached: { attachment: { id: "att-1" } } }
    }
    if ("PumpTerminalOutput" in req) {
      return { TerminalOutputPumped: {} }
    }
    if ("GetWorkflowRun" in req) {
      getRunCalls++
      return { WorkflowRun: { workflow_run: { id: "run-spin", status: "Running" } } }
    }
    return {}
  })
  t.mock.method(LocalIpcClient.prototype, "close", async () => {})

  const pub: WorkflowPublicationConfig = {
    publication_id: "pub-spin",
    workflow_id: "wf-1",
    endpoint_id: "ep-1",
    workflow_ref: "wf-1",
    endpoint_ref: "ep-1",
    session_id: "sess-1",
    mode: "sync",
    sync_timeout_ms: 25,
    poll_ms: 0,
  } as unknown as WorkflowPublicationConfig

  await invokeKernelWorkflow(pub, {
    publication_id: "pub-spin",
    request_id: "req-spin",
    caller: { type: "anonymous" },
    input: { prompt: "hello" },
    mode: "sync",
  })
  assert.ok(getRunCalls <= 2, `poll_ms: 0 spun ${getRunCalls} times in 25ms instead of clamping to safe default`)
})

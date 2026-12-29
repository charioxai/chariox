// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { plainPublicationRuntimeError, publicationOpenUrl, publicationRuntimeError, publicationStatus, publicationViewerUrl, workflowPublicationRuntimeOutcome } from "./workflow-publication-access.js"

test("MP-08 a trigger's status follows what the kernel reports", () => {
  assert.deepEqual(publicationStatus({ enabled: false, status: "running" }), { label: "disabled", tone: "warning" })
  assert.deepEqual(publicationStatus({ status: "Running" }), { label: "running", tone: "ready" })
  assert.deepEqual(publicationStatus({ status: "starting" }), { label: "starting", tone: "working" })
  assert.deepEqual(publicationStatus({ status: "failed" }), { label: "failed", tone: "error" })
  assert.deepEqual(publicationStatus({ status: "stopped" }), { label: "stopped", tone: "idle" })
  assert.deepEqual(publicationStatus({}), { label: "configured", tone: "ready" })
})

test("MP-08 a trigger's address prefers a reachable URL over a loopback one", () => {
  assert.equal(publicationOpenUrl({ open_url: "http://127.0.0.1:8788/hook", tunnel_url: "https://tunnel.example/hook" }), "https://tunnel.example/hook")
  assert.equal(publicationOpenUrl({ open_url: "http://127.0.0.1:8788/hook" }), "http://127.0.0.1:8788/hook")
  assert.equal(publicationOpenUrl({ deployment: { url: "https://deployed.example/hook" } }), "https://deployed.example/hook")
  assert.equal(publicationOpenUrl({}), null)
  assert.equal(publicationViewerUrl({ viewer_url: "https://viewer.example/" }), "https://viewer.example/")
  assert.equal(publicationViewerUrl({ open_url: "http://localhost:9/x" }), "http://localhost:9/x")
})

test("MP-08 a trigger's runtime error comes from the last error or an unreachable runtime", () => {
  assert.equal(publicationRuntimeError({ runtime_last_error: " port in use " }), "port in use")
  assert.equal(publicationRuntimeError({ runtime: { reachable: false, error: "connection refused" } }), "connection refused")
  assert.equal(publicationRuntimeError({ runtime: { reachable: true, error: "stale" } }), "")
})

test("MP-08 the kernel's start answer names what happened and where the trigger listens", () => {
  assert.deepEqual(workflowPublicationRuntimeOutcome({ WorkflowPublicationRuntimeControlled: { status: "started", message: " ok ", local_url: "http://127.0.0.1:8788/hook" } }, "start"), { status: "started", message: "ok", url: "http://127.0.0.1:8788/hook" })
  assert.deepEqual(workflowPublicationRuntimeOutcome({ WorkflowPublicationRuntimeControlled: { status: "running", viewer_url: "https://v.example/", open_url: "https://o.example/" } }, "inspect"), { status: "running", message: null, url: "https://v.example/" })
  assert.deepEqual(workflowPublicationRuntimeOutcome({}, "stop"), { status: "stop requested", message: null, url: null })
})

test("row 3009: start failure text is one plain sentence without file paths, commands, or env vars", () => {
  const missingOld = plainPublicationRuntimeError("chariox-cli was not found beside `/usr/local/bin/chariox-kernel`; set CHARIOX_CLI_BIN to enable publication runtime lifecycle")
  assert.equal(missingOld, "This machine's Chariox is incomplete. Update it.")
  assert.doesNotMatch(missingOld, /chariox-cli|CHARIOX_CLI_BIN|\/usr\//)

  const missingNew = plainPublicationRuntimeError("This machine's Chariox is incomplete. Update it.")
  assert.equal(missingNew, "This machine's Chariox is incomplete. Update it.")
  assert.doesNotMatch(missingNew, /chariox-cli|CHARIOX_|\/usr\//)

  const noFreePort = plainPublicationRuntimeError("No free port on this machine.")
  assert.equal(noFreePort, "No free port on this machine.")

  const rawPath = plainPublicationRuntimeError("spawn /opt/chariox/bin/node ENOENT")
  assert.equal(rawPath, "The trigger could not start on this machine.")
  assert.doesNotMatch(rawPath, /\/opt\/|node/)
})

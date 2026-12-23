import assert from "node:assert/strict"
import { Readable, Writable } from "node:stream"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { runExec } from "./exec-command.js"
import { runExecPlace } from "./exec-place-command.js"
import {
  formatPublicationDeploymentListRow,
  runPublicationDeploymentCommand,
} from "./publication-deployment-command.js"
import { parseTerminalArgs, resolveTerminalEndpoint } from "./terminal-command.js"
import { parseTriggerAdd } from "./trigger-add-command.js"

const noopSink = () => new Writable({ write(_chunk, _enc, done) { done() } })

test("terminal args reject blank/duplicate/flag-like values and endpoint brackets IPv6 and bounds port", () => {
  for (const argv of [
    ["--session", "   "],
    ["--kernel", "--session", "room"],
    ["--session", "a", "--session", "b"],
    ["--kernel", "a", "--kernel", "b"],
    ["--kernel-url", "ws://a", "--kernel-url", "ws://b"],
  ]) {
    assert.equal(typeof parseTerminalArgs(argv), "string", argv.join(" "))
  }
  assert.equal(resolveTerminalEndpoint(undefined, { CHARIOX_KERNEL_HOST: "::1", CHARIOX_KERNEL_PORT: "43118" }), "ws://[::1]:43118")
  assert.throws(() => resolveTerminalEndpoint(undefined, { CHARIOX_KERNEL_PORT: "0" }), /Invalid CHARIOX_KERNEL_PORT/)
  assert.throws(() => resolveTerminalEndpoint(undefined, { CHARIOX_KERNEL_PORT: "70000" }), /Invalid CHARIOX_KERNEL_PORT/)
  assert.throws(() => resolveTerminalEndpoint(undefined, { CHARIOX_KERNEL_PORT: "0x10" }), /Invalid CHARIOX_KERNEL_PORT/)
})

test("parseTriggerAdd rejects blank option values, duplicate methods, non-decimal timings, and non-object schemas", () => {
  for (const cmd of [
    "/trigger add http --route '   '",
    "/trigger add http --methods GET,GET",
    "/trigger add http --sync-timeout-ms 0x10",
    "/trigger add http --poll-ms 1e2",
    "/trigger add http --input-schema '[]'",
    "/trigger add http --input-schema '123'",
    "/trigger add schedule --cron '   '",
  ]) {
    assert.throws(() => parseTriggerAdd(cmd), cmd)
  }
  const ok = parseTriggerAdd("/trigger add http --methods GET,POST --sync-timeout-ms 5000 --input-schema '{\"type\":\"object\"}'")
  assert.equal(ok.source.kind, "http")
})

test("publication deployment CLI rejects malformed options before loading profile and guards non-finite metrics", async () => {
  for (const argv of [
    ["publication", "deploy", "   ", "--mode", "local-runtime"],
    ["publication", "deploy", "--mode", "local-runtime"],
    ["publication", "deploy", "pkg", "--mode", "local-runtime", "--mode", "hosted-container"],
    ["publication", "deploy", "pkg", "--slug", "--mode", "local-runtime"],
    ["publication", "deploy", "pkg", "--mode", "local-runtime", "--credential-profile", "   "],
    ["publication", "deployments", "show", "   "],
    ["publication", "deployments", "reupload", "dep-1", "   "],
    ["publication", "deployments", "bogus"],
  ]) {
    await assert.rejects(runPublicationDeploymentCommand(argv), argv.join(" "))
  }

  const row = formatPublicationDeploymentListRow({
    id: "dep-1",
    mode: "hosted_container",
    slug: "shop",
    publicBaseUrl: "https://pub.test/shop/",
    status: "running",
    publicationId: "pub-1",
    transport: "human_http",
    readyReplicaCount: Number.NaN,
    activeReplicaCount: Number.POSITIVE_INFINITY,
    queueDepth: Number.NaN,
  })
  assert.match(row, /\tunknown\tunknown\thttps:\/\/pub\.test\/shop\//)
})

test("exec place and exec reject invalid options and prototype-inherited or malformed RunCommand replies", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(runExecPlace({ session: "   ", execId: "e1", kernel: "k1" }, neverSend), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runExecPlace({ session: "s1", execId: "e1", kernel: "k1", directory: "   " }, neverSend), (e: CommandFailure) => e.code === "usage")

  const inheritedPlace = Object.create({ RunCommand: { result: { result: "exec_opened", exec_id: "e2" } } })
  await assert.rejects(runExecPlace({ session: "s1", execId: "e1", kernel: "k1" }, async () => inheritedPlace), (e: CommandFailure) => e.code === "exec_place_unreadable")

  const io = () => ({ stdin: Readable.from([]), stdout: noopSink(), stderr: noopSink() })
  await assert.rejects(runExec({ command: ["   "] }, neverSend, io()), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runExec({ command: ["/bin/true"], timeoutSeconds: 0 }, neverSend, io()), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runExec({ command: ["/bin/true"], timeoutSeconds: Number.NaN }, neverSend, io()), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runExec({ command: ["/bin/true"], session: "   " }, neverSend, io()), (e: CommandFailure) => e.code === "usage")

  const inheritedExec = Object.create({ RunCommand: { result: { result: "exec_opened", exec_id: "e1" } } })
  await assert.rejects(runExec({ command: ["/bin/true"] }, async () => inheritedExec, io()), (e: CommandFailure) => e.code === "kernel_error")
  await assert.rejects(
    runExec({ command: ["/bin/true"] }, async (body) => {
      const op = (body.RunCommand as { operation: { operation: string } }).operation.operation
      if (op === "exec_open") return { RunCommand: { result: { result: "exec_opened", exec_id: "e1" } } }
      return { RunCommand: { result: { result: "exec_output", output: { chunks: "bad", next_cursor: 0 } } } }
    }, io()),
    /malformed exec output/,
  )
})

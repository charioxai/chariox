import assert from "node:assert/strict"
import { chmodSync, existsSync, mkdtempSync, mkdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import {
  applyProviderPreferenceDefaults,
  defaultKernelEndpoint,
  parseArgs,
  parseTerminalPairingLink,
} from "./cli-options.js"
import { openExternalUrl } from "./external-url.js"
import { runFilesVerb } from "./kernel-files.js"
import { kernelUnixClient } from "./kernel-unix-client.js"

test("openExternalUrl refuses non-http(s), control-char, and flag-like URLs without spawning opener", { skip: process.platform === "win32" }, async () => {
  const dir = mkdtempSync(join(tmpdir(), "chx-url-refuse-"))
  const marker = join(dir, "spawned")
  const helper = join(dir, process.platform === "darwin" ? "open" : "xdg-open")
  writeFileSync(helper, `#!/usr/bin/env node\nrequire("node:fs").writeFileSync(${JSON.stringify(marker)}, "ran")\n`)
  chmodSync(helper, 0o700)
  const prevPath = process.env.PATH
  try {
    process.env.PATH = `${dir}:${prevPath ?? ""}`
    for (const bad of ["file:///etc/passwd", "javascript:alert(1)", "-a", "https://example.test/\n", "   ", "not-a-url"]) {
      assert.equal(await openExternalUrl(bad), false, bad)
    }
    assert.equal(existsSync(marker), false)
  } finally {
    if (prevPath === undefined) delete process.env.PATH
    else process.env.PATH = prevPath
    rmSync(dir, { recursive: true, force: true })
  }
})

test("cli-options guards IPv6/port bounds, pairing link payload/scheme, blank values, and prototype providers", () => {
  assert.throws(() => parseArgs(["--session", "   "]), /missing value for --session/)

  const prevUrl = process.env.CHARIOX_KERNEL_URL
  const prevHost = process.env.CHARIOX_KERNEL_HOST
  const prevPort = process.env.CHARIOX_KERNEL_PORT
  try {
    delete process.env.CHARIOX_KERNEL_URL
    process.env.CHARIOX_KERNEL_HOST = "::1"
    process.env.CHARIOX_KERNEL_PORT = "43118"
    assert.equal(defaultKernelEndpoint(), "ws://[::1]:43118/kernel")
    process.env.CHARIOX_KERNEL_PORT = "99999"
    assert.throws(() => defaultKernelEndpoint(), /invalid CHARIOX_KERNEL_PORT/)
    process.env.CHARIOX_KERNEL_PORT = "0x10"
    assert.throws(() => defaultKernelEndpoint(), /invalid CHARIOX_KERNEL_PORT/)
  } finally {
    if (prevUrl === undefined) delete process.env.CHARIOX_KERNEL_URL; else process.env.CHARIOX_KERNEL_URL = prevUrl
    if (prevHost === undefined) delete process.env.CHARIOX_KERNEL_HOST; else process.env.CHARIOX_KERNEL_HOST = prevHost
    if (prevPort === undefined) delete process.env.CHARIOX_KERNEL_PORT; else process.env.CHARIOX_KERNEL_PORT = prevPort
  }

  const encode = (value: unknown) => `chariox-terminal-pair-v1.${Buffer.from(JSON.stringify(value)).toString("base64url")}`
  assert.throws(() => parseTerminalPairingLink(encode(null)), /must be a JSON object/)
  assert.throws(() => parseTerminalPairingLink(encode([])), /must be a JSON object/)
  assert.throws(
    () => parseTerminalPairingLink(encode({ relay_url: "javascript:alert(1)", relay_token: "t", target_daemon_id: "k" })),
    /ws:\/\/ or wss:\/\//,
  )

  const opts = parseArgs(["--provider", "toString"])
  applyProviderPreferenceDefaults(opts, { providers: {} })
  assert.equal(opts.model, "default")
})

test("kernelUnixClient rejects unsafe kernel ids, NUL socket paths, and prototype registry keys", () => {
  const root = mkdtempSync(join(tmpdir(), "chx-unix-guard-"))
  const names = ["CHARIOX_HOME", "CHARIOX_DAEMON_ID", "CHARIOX_DAEMON_SOCKET", "CHARIOX_KERNEL_HOST", "CHARIOX_KERNEL_PORT"] as const
  const previous = names.map(name => process.env[name])
  try {
    for (const name of names) delete process.env[name]
    process.env.CHARIOX_HOME = root
    mkdirSync(join(root, "kernels"), { recursive: true })
    writeFileSync(join(root, "kernels/registry.json"), JSON.stringify({ kernels: { "127.0.0.1:43118": { kernel_id: "bad\\id" } } }))
    assert.throws(() => kernelUnixClient(), (e: unknown) => e instanceof CommandFailure && e.code === "kernel_unreachable")

    writeFileSync(join(root, "kernels/registry.json"), JSON.stringify({ kernels: [] }))
    process.env.CHARIOX_DAEMON_ID = "."
    assert.throws(() => kernelUnixClient(), (e: unknown) => e instanceof CommandFailure && e.code === "kernel_unreachable")

    assert.throws(() => kernelUnixClient("/tmp/bad\0.sock"), /absolute path/)
  } finally {
    names.forEach((name, i) => { if (previous[i] === undefined) delete process.env[name]; else process.env[name] = previous[i] })
    rmSync(root, { recursive: true, force: true })
  }
})

test("runFilesVerb rejects blank args and malformed or prototype-inherited kernel envelopes", async () => {
  const neverSend = async () => { throw new Error("should not send") }
  await assert.rejects(runFilesVerb("stat", ["   "], { sha256: false, overwrite: false }, neverSend), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runFilesVerb("sync-status", ["   "], { sha256: false, overwrite: false }, neverSend), (e: CommandFailure) => e.code === "usage")
  await assert.rejects(runFilesVerb("sync-create", ["/data"], { sha256: false, overwrite: false, name: "   ", peers: ["m:/d"] }, neverSend), (e: CommandFailure) => e.code === "usage")

  const inheritedStat = Object.create({ KernelFileStat: { stat: { exists: false } } })
  await assert.rejects(runFilesVerb("stat", ["/a"], { sha256: false, overwrite: false }, async () => inheritedStat), (e: CommandFailure) => e.code === "kernel_error")
  await assert.rejects(runFilesVerb("ls", ["/a"], { sha256: false, overwrite: false }, async () => ({ KernelDirectoryListed: null })), (e: CommandFailure) => e.code === "kernel_error")
  await assert.rejects(runFilesVerb("sync-list", [], { sha256: false, overwrite: false }, async () => ({})), (e: CommandFailure) => e.code === "kernel_error")
})

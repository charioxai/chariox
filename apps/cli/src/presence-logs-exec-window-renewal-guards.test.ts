import assert from "node:assert/strict"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Readable } from "node:stream"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import type { LocalIpcClient, RelayClientIdentity } from "./ipc.js"
import { MAX_INLINE_STDIN_BYTES, readExecInput } from "./kernel-exec.js"
import { transferWindowed } from "./kernel-file-window.js"
import { loadLocalKernelPresences, localKernelEndpoint } from "./local-kernel-presence.js"
import { matchingLogRecords, parseLogViewerArgs } from "./logs.js"
import { startPairedRelayRenewal } from "./paired-relay-renewal.js"

test("local kernel presence avoids double-bracketing IPv6 and ignores malformed presence records", () => {
  assert.equal(localKernelEndpoint({
    kernelId: "k1", machineId: "m1", host: "[::1]", port: 43118, heartbeatAtMs: 1,
  }), "ws://[::1]:43118/kernel")

  const dir = mkdtempSync(join(tmpdir(), "chx-presence-guard-"))
  try {
    writeFileSync(join(dir, "null.json"), "null")
    writeFileSync(join(dir, "arr.json"), "[]")
    writeFileSync(join(dir, "bad-types.json"), JSON.stringify({
      schema_version: 1, kernel_id: 123, machine_id: "m", host: "127.0.0.1", port: 43118, heartbeat_at_ms: 1000,
    }))
    assert.deepEqual(loadLocalKernelPresences(dir, 1000), [])
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("logs parser rejects invalid --level, non-positive/non-decimal --limit, blank values, and limit<=0 slice", () => {
  for (const argv of [
    ["--level", "verbose"],
    ["--limit", "0"],
    ["--limit", "-5"],
    ["--limit", "10abc"],
    ["--limit", "0x10"],
    ["--session", "   "],
    ["--component", "--follow"],
  ]) {
    assert.throws(() => parseLogViewerArgs(argv), argv.join(" "))
  }
  const dir = mkdtempSync(join(tmpdir(), "chx-logs-limit-"))
  try {
    writeFileSync(join(dir, "daemon.ndjson"), `${JSON.stringify({ timestamp_ms: 1, level: "info", process_kind: "daemon", pid: 1, component: "c", message: "m" })}\n`)
    assert.deepEqual(matchingLogRecords(dir, { limit: 0 }), [])
    assert.deepEqual(matchingLogRecords(dir, { limit: Number.NaN }), [])
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("readExecInput rejects blank --stdin-file, non-positive timeout, and enforces UTF-8 byte cap for string chunks", async () => {
  await assert.rejects(
    readExecInput(Readable.from([]), { file: "   ", timeoutSeconds: 5 }),
    (e: unknown) => e instanceof CommandFailure && e.code === "usage",
  )
  await assert.rejects(
    readExecInput(Readable.from([]), { timeoutSeconds: 0 }),
    (e: unknown) => e instanceof CommandFailure && e.code === "usage",
  )
  // 25_000 3-byte UTF-8 chars = 75_000 bytes > 65_536 bytes (even though string.length === 25_000)
  const multibyte = "€".repeat(25_000)
  assert.ok(multibyte.length < MAX_INLINE_STDIN_BYTES)
  assert.ok(Buffer.byteLength(multibyte, "utf8") > MAX_INLINE_STDIN_BYTES)
  await assert.rejects(
    readExecInput(Readable.from([multibyte]), { wait: true, timeoutSeconds: 5 }),
    (e: unknown) => e instanceof CommandFailure && e.code === "exec_stdin_too_large",
  )
})

test("transferWindowed rejects invalid ranges and zero-length chunk answers instead of looping forever", async () => {
  await assert.rejects(
    transferWindowed({
      size: 10, from: 20, roundTripMs: 1, now: () => 0,
      request: async () => ({ length: 1 }), accept: async () => {},
    }),
    (e: unknown) => e instanceof CommandFailure && e.code === "file_io_failed",
  )
  await assert.rejects(
    transferWindowed({
      size: 10, from: 0, roundTripMs: Number.NaN, now: () => 0,
      request: async () => ({ length: 0 }), accept: async () => {},
    }),
    (e: unknown) => e instanceof CommandFailure && e.code === "file_io_failed",
  )
})

test("startPairedRelayRenewal rejects non-finite renewal expiry from issuer", async () => {
  const thumbprint = "a".repeat(64)
  const encode = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url")
  const makeToken = (expOffsetSec: number) => [
    encode({ alg: "EdDSA", typ: "JWT" }),
    encode({ iss: "chariox-kernel:home", sub: "cli-1", exp: Math.floor(Date.now() / 1000) + expOffsetSec, allowed_targets: ["home"], public_key_thumbprint: thumbprint }),
    "sig",
  ].join(".")
  let renew: (() => Promise<unknown>) | undefined
  const visible = { startRelayAuthRenewal: (_expiry: number, cb: typeof renew) => { renew = cb } } as unknown as LocalIpcClient
  const issuer = {
    send: async () => ({
      RelayClientTokenIssued: {
        token: { relay_url: "ws://relay.test", relay_token: makeToken(900), target_daemon_id: "home", token_id: "t2", expires_at_ms: Number.NaN },
      },
    }),
    close: async () => {},
  } as unknown as LocalIpcClient
  startPairedRelayRenewal(visible, {
    token: makeToken(600), subject: "cli-1", endpoint: "ws://relay.test", target: "home", terminalId: "",
    identity: { publicKeyThumbprint: thumbprint } as RelayClientIdentity,
    createClient: () => issuer,
  })
  await assert.rejects(renew!(), /invalid expiry/)
})

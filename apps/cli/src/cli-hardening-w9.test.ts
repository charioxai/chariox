import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import { AppPublisherEnrollment, formatPublisherReview } from "./app-publisher-file.js"
import { getClientCatalogRevisions } from "./client-catalog-api.js"
import { withCloudClientProfileLock } from "./cloud-client-profile-lock.js"
import { createInitialCloudClientTokenIssuer } from "./cloud-client-token-issuer.js"
import type { LocalIpcClient } from "./ipc.js"
import { codexNativePermissionChoice } from "./native-tui/codex-permission.js"

test("app-publisher-file rejects null IPC replies and avoids prototype lookup on error codes and review phases", async () => {
  const nullSend = async () => null as unknown as Record<string, unknown>
  const enrollmentNull = new AppPublisherEnrollment(nullSend, () => {})
  await assert.rejects(
    () => enrollmentNull.status("req-1"),
    /Kernel returned an invalid publisher review receipt/,
  )

  const protoCodeSend = async () => ({ AppRequestFailed: { code: "toString" } })
  const enrollmentProto = new AppPublisherEnrollment(protoCodeSend, () => {})
  await assert.rejects(
    () => enrollmentProto.status("req-2"),
    /Publisher request failed\. Review req-2\./,
  )

  const formatted = formatPublisherReview({
    request_id: "req-3",
    publisher_id: "pub-1",
    phase: "toString" as unknown as "pending",
  } as unknown as Parameters<typeof formatPublisherReview>[0])
  assert.doesNotMatch(formatted, /native code/)
  assert.match(formatted, /Publisher review status: pub-1\. Review req-3\./)
})

test("getClientCatalogRevisions rejects null variant payload and non-string terminal_commands without TypeError", async () => {
  const nullPayloadClient = {
    send: async () => ({ ClientCatalogRevisions: null }),
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => getClientCatalogRevisions(nullPayloadClient),
    /malformed client catalog revisions/,
  )

  const coercedTerminalClient = {
    send: async () => ({
      ClientCatalogRevisions: {
        revisions: {
          provider_accounts: "a".repeat(64),
          provider_catalog: "b".repeat(64),
          provider_commands: "c".repeat(64),
          terminal_commands: { toString: () => `sha256:${"d".repeat(64)}` },
        },
      },
    }),
  } as unknown as LocalIpcClient

  await assert.rejects(
    () => getClientCatalogRevisions(coercedTerminalClient),
    /malformed client catalog revisions/,
  )
})

test("createInitialCloudClientTokenIssuer fails with clear error when local RelayStatus omits daemon_id", async () => {
  const jwt = [
    Buffer.from(JSON.stringify({ alg: "HS256", typ: "JWT" })).toString("base64url"),
    Buffer.from(JSON.stringify({ public_key_thumbprint: "thumb-1", allowed_targets: ["daemon-target"] })).toString("base64url"),
    "sig",
  ].join(".")
  const client = {
    socketPath: "ws://127.0.0.1:41234/kernel",
    send: async (req: Record<string, unknown>) => {
      if ("IssueCloudRelayClientToken" in req) {
        return {
          CloudRelayClientTokenIssued: {
            profile: {
              api_url: "https://cloud.example.test",
              email: "user@example.test",
              account_id: "account-1",
              user_id: "user-1",
              account_slug: "account",
              realm_id: "realm-1",
              relay_url: "wss://relay.example.test",
              issuer_id: "issuer-1",
              client_id: "paired-1",
            },
            token: {
              relay_token: jwt,
              token_expires_at: new Date(Date.now() + 60_000).toISOString(),
              relay_url: "wss://relay.example.test",
            },
          },
        }
      }
      if ("RelayStatus" in req) {
        return { Error: { code: "unavailable", message: "relay unavailable" } }
      }
      return {}
    },
  } as unknown as LocalIpcClient

  const issuer = createInitialCloudClientTokenIssuer(client, "client-1", () => ({
    publicKeyThumbprint: "thumb-1",
  }))
  await assert.rejects(
    () => issuer({ clientId: "paired-1" } as unknown as Parameters<typeof issuer>[0], "target"),
    /relay daemon id/i,
  )
})

test("withCloudClientProfileLock rejects empty/NUL paths and FIFOs cleanly while still locking regular files", async (t) => {
  await assert.rejects(
    () => withCloudClientProfileLock("", async () => "ok"),
    /unsafe Cloud profile lock/,
  )
  await assert.rejects(
    () => withCloudClientProfileLock("/tmp/bad\0lock", async () => "ok"),
    /unsafe Cloud profile lock/,
  )

  const dir = await mkdtemp(join(tmpdir(), "chariox-profile-lock-w9-"))
  t.after(async () => { await rm(dir, { recursive: true, force: true }) })

  const fifoPath = join(dir, "lock.fifo")
  execFileSync("mkfifo", ["-m", "600", fifoPath])
  await assert.rejects(
    () => withCloudClientProfileLock(fifoPath, async () => "ok"),
    /unsafe Cloud profile lock/,
  )

  const lockPath = join(dir, "profile.lock")
  const result = await withCloudClientProfileLock(lockPath, async () => "acquired")
  assert.equal(result, "acquired")
})

test("codexNativePermissionChoice guards null messages, array results, and inherited permissions keys", () => {
  assert.equal(codexNativePermissionChoice(null as unknown as Record<string, unknown>), null)
  assert.equal(codexNativePermissionChoice({ result: [] as unknown as Record<string, unknown> }), null)
  assert.equal(
    codexNativePermissionChoice({ result: Object.create({ permissions: { network: true } }) }),
    null,
  )
  assert.equal(
    codexNativePermissionChoice({ result: { permissions: { network: true } } }),
    "allow_once",
  )
})

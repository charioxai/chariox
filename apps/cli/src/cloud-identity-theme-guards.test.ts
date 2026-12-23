import assert from "node:assert/strict"
import { execFile } from "node:child_process"
import { mkdtemp, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { promisify } from "node:util"

import { createCliRelayIdentityStore } from "./cli-relay-identity-store.js"
import { CloudClient } from "./cloud-client.js"
import { CloudClientAuthError, CloudClientCredentialStore, type CloudClientCredential } from "./cloud-client-credential-store.js"
import { parseThemeDefinition } from "./theme-definition-parser.js"
import { themeDefinition } from "./theme-registry.js"

const execute = promisify(execFile)

test("CloudClientCredentialStore rejects null JSON, non-regular FIFOs promptly, and null refresh responses", async t => {
  const root = await mkdtemp(join(tmpdir(), "chx-cloud-cred-guard-"))
  t.after(() => rm(root, { recursive: true, force: true }))

  const nullPath = join(root, "null.json")
  await writeFile(nullPath, "null", { mode: 0o600 })
  await assert.rejects(
    new CloudClientCredentialStore(nullPath).load(),
    (err: unknown) => err instanceof CloudClientAuthError && err.code === "invalid_credential_file",
  )

  if (process.platform !== "win32") {
    const fifoPath = join(root, "cred.fifo")
    await execute("mkfifo", ["-m", "600", fifoPath])
    await assert.rejects(
      new CloudClientCredentialStore(fifoPath).load(),
      (err: unknown) => err instanceof CloudClientAuthError && err.code === "unsafe_credential_file",
    )
  }

  const refreshPath = join(root, "refresh.json")
  const store = new CloudClientCredentialStore(refreshPath)
  const key = "a".repeat(64)
  await store.saveLogin({
    profile: { accountId: "acc", apiUrl: "https://cloud.example.test" } as CloudClientCredential["profile"],
    clientId: "cli-1",
    publicKeyThumbprint: key,
    refreshCredential: "ref-1",
    accessToken: "acc-1",
    expiresAtMs: 0,
  })
  t.mock.method(globalThis, "fetch", async () => Response.json(null))
  await assert.rejects(
    store.session(key),
    (err: unknown) => err instanceof CloudClientAuthError && err.code === "invalid_refresh_response",
  )
})

test("createCliRelayIdentityStore rejects null JSON and non-regular FIFOs without blocking", async t => {
  const root = await mkdtemp(join(tmpdir(), "chx-relay-id-guard-"))
  t.after(() => rm(root, { recursive: true, force: true }))

  const nullPath = join(root, "identity.json")
  await writeFile(nullPath, "null", { mode: 0o600 })
  assert.throws(() => createCliRelayIdentityStore(nullPath).load(), /unsupported format/)

  if (process.platform !== "win32") {
    const fifoPath = join(root, "identity.fifo")
    await execute("mkfifo", ["-m", "600", fifoPath])
    assert.throws(() => createCliRelayIdentityStore(fifoPath).load(), /owned, bounded, single-link/)
  }
})

test("CloudClient rejects malformed directory/token responses and CloudClientCollaboration handles non-array/invalid-date replies", async t => {
  const key = "a".repeat(64)
  const cred: CloudClientCredential = {
    profile: {
      accountId: "acc-1",
      realmId: "realm-1",
      userId: "user-1",
      apiUrl: "http://127.0.0.1:44123",
      relayUrl: "ws://127.0.0.1:44124",
    } as CloudClientCredential["profile"],
    clientId: "cli-1",
    publicKeyThumbprint: key,
    refreshCredential: "ref-1",
    accessToken: "tok-1",
    expiresAtMs: Date.now() + 600_000,
  }
  const fakeStore = {
    load: async () => cred,
    session: async () => cred,
    rememberSessionScope: async () => {},
  } as unknown as CloudClientCredentialStore
  const client = new CloudClient(fakeStore, () => ({ publicKeyThumbprint: key }) as never)
  t.after(() => client.stop())

  t.mock.method(globalThis, "fetch", async (input: string | URL | Request) => {
    const url = new URL(String(input))
    if (url.pathname === "/relay/targets") return Response.json({ targets: "not-an-array" })
    if (url.pathname === "/relay/token") return Response.json({ token: 123, expiresAt: null })
    if (url.pathname === "/sessions/members") return Response.json({ sessionId: "s1", members: null })
    if (url.pathname === "/collaborators/recent") {
      return Response.json({
        collaborators: [
          { userId: "u2", email: "u2@e.test", lastCollaboratedAt: "not-a-date", sharedSessionCount: 1 },
          { userId: "u1", email: "u1@e.test", lastCollaboratedAt: "2026-10-06T10:00:00Z", sharedSessionCount: 2 },
        ],
      })
    }
    return Response.json({})
  })

  await assert.rejects(
    client.directory(),
    (err: unknown) => err instanceof CloudClientAuthError && err.code === "invalid_directory_response",
  )
  await assert.rejects(
    client.issue("k1"),
    (err: unknown) => err instanceof CloudClientAuthError && err.code === "invalid_grant_response",
  )
  assert.deepEqual(await client.collaboration.sessionMembers("s1"), { session_id: "s1", members: [] })
  const collaborators = await client.collaboration.collaborators()
  assert.deepEqual(collaborators.map((c) => c.user_id), ["u1", "u2"])
})

test("parseThemeDefinition rejects reserved ids, prototype color lookups, and excessive nesting depth", () => {
  const fallback = themeDefinition("opencode").colors
  for (const badId of [".", "..", "__proto__", "constructor", "prototype"]) {
    assert.throws(
      () => parseThemeDefinition({ id: badId, palette: { primary: "#112233" } }, fallback),
      /theme id/,
    )
  }

  assert.throws(
    () => parseThemeDefinition({ id: "proto-ref", defs: {}, theme: { primary: "toString" } }, fallback),
    /unknown color 'toString'/,
  )

  let nested: Record<string, unknown> = { dark: "#112233" }
  for (let i = 0; i < 60; i += 1) {
    nested = { dark: nested }
  }
  assert.throws(
    () => parseThemeDefinition({ id: "deep-nest", defs: {}, theme: { primary: nested } }, fallback),
    /maximum color reference depth/,
  )
})

import assert from "node:assert/strict"
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import { workflowPublicationPackageDigest } from "@chariox/kernel-client/workflow-publication-package-digest"

import { createCliRelayIdentityStore } from "./cli-relay-identity-store.js"
import { CloudClientAuthError, CloudClientCredentialStore } from "./cloud-client-credential-store.js"
import { preparePublicationReleasePackage } from "./deployed-workflow-package.js"
import { deploymentContractFixture } from "./deployed-workflow-package.test-support.js"
import { bridgeRemoteNativeProviderEndpoint } from "./native-tui/remote-endpoint-bridge.js"
import { parseThemeDefinition } from "./theme-definition-parser.js"
import { themeDefinition } from "./theme-registry.js"

const fallbackColors = themeDefinition("opencode").colors

test("remote-endpoint-bridge rejects leading-dash SSH hosts and recognizes bracketed IPv6 loopback", async () => {
  const prevHost = process.env.CHARIOX_NATIVE_PROVIDER_ENDPOINT_SSH_HOST
  try {
    process.env.CHARIOX_NATIVE_PROVIDER_ENDPOINT_SSH_HOST = "-oProxyCommand=id"
    await assert.rejects(
      () => bridgeRemoteNativeProviderEndpoint("http://127.0.0.1:43118", "codex"),
      /invalid SSH host/i,
    )

    process.env.CHARIOX_NATIVE_PROVIDER_ENDPOINT_SSH_HOST = "remote.example"
    await assert.rejects(
      () => bridgeRemoteNativeProviderEndpoint("http://[::1]", "codex"),
      /cannot bridge codex native provider endpoint without a port/,
    )
  } finally {
    if (prevHost === undefined) delete process.env.CHARIOX_NATIVE_PROVIDER_ENDPOINT_SSH_HOST
    else process.env.CHARIOX_NATIVE_PROVIDER_ENDPOINT_SSH_HOST = prevHost
  }
})

test("deployed-workflow-package normalizes dot-only alias filenames and rejects symlinks", async () => {
  const root = await mkdtemp(join(tmpdir(), "chariox-cli-hardening-pkg-"))
  try {
    await mkdir(join(root, "public"))
    const publication = Buffer.from(JSON.stringify({
      schema_version: 1,
      package_version: 4,
      publication_id: "publication-1",
      alias: "..",
      source_session_id: "session-1",
      workflow_id: "workflow-1",
      deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
      hooks: [{ id: "hook-1", endpoint_id: "endpoint-1", transport: "human_http" }],
    }, null, 2) + "\n")
    const index = Buffer.from("<!doctype html><title>Demo</title>\n")
    const packageId = workflowPublicationPackageDigest([
      { path: "publication.json", content: publication, executable: false },
      { path: "public/index.html", content: index, executable: false },
    ])
    const contract = Buffer.from(JSON.stringify(deploymentContractFixture(packageId), null, 2) + "\n")
    await writeFile(join(root, "publication.json"), publication)
    await writeFile(join(root, "deployment-contract.json"), contract)
    await writeFile(join(root, "public/index.html"), index)

    const prepared = await preparePublicationReleasePackage(root)
    assert.equal(prepared.artifact.filename, "publication-package.tar.gz")

    await symlink("/etc/hostname", join(root, "leak.txt"))
    await assert.rejects(
      () => preparePublicationReleasePackage(root),
      /must be a regular file/,
    )
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("cloud-client-credential-store rejects null JSON and non-string credential fields with CloudClientAuthError", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-hardening-cred-"))
  try {
    const nullPath = join(dir, "null-cred.json")
    await writeFile(nullPath, "null", { mode: 0o600 })
    await chmod(nullPath, 0o600)
    await assert.rejects(
      () => new CloudClientCredentialStore(nullPath).load(),
      (error: unknown) => error instanceof CloudClientAuthError && error.code === "invalid_credential_file",
    )

    const badTypesPath = join(dir, "bad-types.json")
    await writeFile(badTypesPath, JSON.stringify({
      profile: { accountId: 123, apiUrl: { nested: true } },
      clientId: "client-1",
      publicKeyThumbprint: "a".repeat(64),
      refreshCredential: "refresh-1",
      accessToken: "token-1",
      expiresAtMs: Date.now() + 300_000,
    }), { mode: 0o600 })
    await chmod(badTypesPath, 0o600)
    await assert.rejects(
      () => new CloudClientCredentialStore(badTypesPath).load(),
      (error: unknown) => error instanceof CloudClientAuthError && error.code === "invalid_credential_file",
    )
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("cli-relay-identity-store rejects null JSON cleanly instead of throwing TypeError", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-hardening-relay-"))
  try {
    const identityPath = join(dir, "cli-identity-v1.json")
    await writeFile(identityPath, "null", { mode: 0o600 })
    await chmod(identityPath, 0o600)
    assert.throws(
      () => createCliRelayIdentityStore(identityPath).load(),
      /CLI relay identity file has an unsupported format/,
    )
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})

test("theme-definition-parser rejects dot-only theme IDs and prototype property color lookups", () => {
  assert.throws(
    () => parseThemeDefinition({ id: "..", palette: {} }, fallbackColors),
    /theme id/,
  )
  assert.throws(
    () => parseThemeDefinition({ id: ".", palette: {} }, fallbackColors),
    /theme id/,
  )
  assert.throws(
    () => parseThemeDefinition({
      id: "safe-theme",
      defs: {},
      theme: { primary: "toString" },
    }, fallbackColors),
    /references unknown color 'toString'/,
  )
})

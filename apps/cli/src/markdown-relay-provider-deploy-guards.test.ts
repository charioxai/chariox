import assert from "node:assert/strict"
import { mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

import type { CloudControlProfile } from "./cloud-control-auth.js"
import {
  checkpointDeploymentSetup,
  DeploymentSetupRequestError,
  getDeploymentSetup,
  listDeploymentSetups,
} from "./deployed-workflow-setup-api.js"
import type { LocalIpcClient } from "./ipc.js"
import {
  listProviderAccountProfiles,
  listProviderProcesses,
  logoutProvider,
} from "./provider-api.js"
import {
  getPublicationDeployment,
  readPublicationPackageMetadata,
} from "./publication-deployment-api.js"
import {
  formatPairingExpiry,
  isKernelIssuedRelayToken,
  requireRelayTokenKeyBinding,
  wrapPairingLink,
} from "./relay-api.js"
import { prepareTranscriptMarkdown } from "./transcript-rich-markdown.js"

const testProfile: CloudControlProfile = {
  apiUrl: "https://cloud.example.test",
  email: "u@example.test",
  accountId: "acc-1",
  userId: "u-1",
  accountSlug: "acc",
  realmId: "r-1",
  relayUrl: "wss://relay.example.test",
  issuerId: "iss-1",
  cloudSessionToken: "tok",
}

test("prepareTranscriptMarkdown omits credential-bearing image links and clamps malformed inline base64 size", () => {
  assert.equal(
    prepareTranscriptMarkdown("![secret](https://user:pass@example.org/pic.png)"),
    "▣ image: secret",
  )
  assert.equal(
    prepareTranscriptMarkdown("![tiny](data:image/png;base64,=)"),
    "▣ image: tiny · png 0 B (inline; open in the web app)",
  )
})

test("relay-api guards NaN width/expiry, non-string tokens, and blank expected thumbprints", () => {
  assert.deepEqual(wrapPairingLink("https://chariox.test/pair/abcdefghijklmnopqrstuvwxyz", Number.NaN), [
    "https://chariox.test/pai",
    "r/abcdefghijklmnopqrstuv",
    "wxyz",
  ])
  assert.equal(formatPairingExpiry(Number.NaN), "-")
  assert.equal(isKernelIssuedRelayToken(null as unknown as string), false)
  assert.throws(() => requireRelayTokenKeyBinding("a.b.c", "   ", "test"), /non-empty CLI public key thumbprint/)
})

test("provider-api rejects prototype-inherited variants and non-array list payloads", async () => {
  const inheritedLogout = Object.create({ ProviderLoggedOut: { provider: "vendor" } })
  const client = { send: async () => inheritedLogout } as unknown as LocalIpcClient
  await assert.rejects(logoutProvider(client, "vendor"), /ProviderLogoutStarted/)

  const badProcesses = { send: async () => ({ ProviderProcessesListed: { processes: "bad" } }) } as unknown as LocalIpcClient
  await assert.rejects(listProviderProcesses(badProcesses), /malformed provider processes/)

  const badProfiles = { send: async () => ({ ProviderAccountProfilesListed: { profiles: null } }) } as unknown as LocalIpcClient
  await assert.rejects(listProviderAccountProfiles(badProfiles), /malformed provider account profiles/)
})

test("publication-deployment-api blocks deployment_contract symlink escape and rejects blank ids / null manifests", async t => {
  const root = await mkdtemp(join(tmpdir(), "chx-pub-deploy-guard-"))
  const outside = await mkdtemp(join(tmpdir(), "chx-pub-deploy-outside-"))
  t.after(() => Promise.all([
    rm(root, { recursive: true, force: true }),
    rm(outside, { recursive: true, force: true }),
  ]))

  const outsideFile = join(outside, "secret.json")
  await writeFile(outsideFile, JSON.stringify({ secret: true }))
  await symlink(outsideFile, join(root, "deployment-contract.json"))
  await writeFile(join(root, "publication.json"), JSON.stringify({
    package_version: 4,
    publication_id: "pub-1",
    workflow_id: "wf-1",
    hooks: [{ endpoint_id: "ep-1" }],
    deployment_contract: { path: "deployment-contract.json", schema_version: 1 },
  }))
  await assert.rejects(
    readPublicationPackageMetadata(root),
    /must stay inside the package directory/,
  )

  await writeFile(join(root, "publication.json"), "null")
  await assert.rejects(
    readPublicationPackageMetadata(root),
    /manifest must be a JSON object/,
  )

  await assert.rejects(
    getPublicationDeployment(testProfile, "   "),
    /deployment id must not be empty/,
  )
})

test("deployed-workflow-setup-api rejects blank ids/keys, invalid versions, and non-JSON 200 replies", async t => {
  await assert.rejects(getDeploymentSetup(testProfile, "   "), /setup id must not be empty/)
  await assert.rejects(
    checkpointDeploymentSetup(testProfile, {
      setupId: "s1",
      expectedVersion: -1,
      operationKey: "op-1",
      checkpoint: { kind: "credentials_ready" },
    }),
    /non-negative integer/,
  )
  await assert.rejects(
    checkpointDeploymentSetup(testProfile, {
      setupId: "s1",
      expectedVersion: 1,
      operationKey: "   ",
      checkpoint: { kind: "credentials_ready" },
    }),
    /operationKey must not be empty/,
  )

  t.mock.method(globalThis, "fetch", async () => new Response("<html>proxy</html>", { status: 200 }))
  await assert.rejects(
    listDeploymentSetups(testProfile),
    (err: unknown) => err instanceof DeploymentSetupRequestError && /non-JSON HTTP 200/.test(err.message),
  )
})

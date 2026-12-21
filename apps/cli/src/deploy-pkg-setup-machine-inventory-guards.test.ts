import assert from "node:assert/strict"
import { rm, symlink } from "node:fs/promises"
import { join } from "node:path"
import test from "node:test"
import type { CloudControlProfile as RelayCloudProfile } from "./cloud-control-auth.js"
import { preparePublicationReleasePackage } from "./deployed-workflow-package.js"
import { deployedWorkflowPackageFixture } from "./deployed-workflow-package.test-support.js"
import { executeDeploymentSetup } from "./deployed-workflow-setup-executor.js"
import type { LocalIpcClient } from "./ipc.js"
import { getKernelInventory } from "./kernel-inventory-api.js"
import { acquireMachineAllocation, getMachineAllocation, machineAllocationRequest } from "./machine-allocation-api.js"

const testProfile = {
  apiUrl: "https://cloud.example.test",
  accountId: "acct-1",
  userId: "user-1",
  accountSlug: "acct",
  realmId: "realm-1",
  relayUrl: "wss://relay.example.test",
  issuerId: "issuer-1",
  email: "test@example.test",
  cloudSessionToken: "token",
} as unknown as RelayCloudProfile

test("preparePublicationReleasePackage rejects symlinks inside the package directory", async () => {
  const root = await deployedWorkflowPackageFixture()
  try {
    await symlink("/etc/hosts", join(root, "escape-link"))
    await assert.rejects(
      preparePublicationReleasePackage(root),
      /must be a regular file/,
    )
  } finally {
    await rm(root, { recursive: true, force: true })
  }
})

test("executeDeploymentSetup rejects blank setupId and fails immediately on unknown stage", async () => {
  const unexpected = async (): Promise<never> => { throw new Error("should not run") }
  const ops = {
    publishSource: unexpected,
    exportPackage: unexpected,
    resolveProject: unexpected,
    verifyRelease: unexpected,
    credentialsReady: unexpected,
    bindRuntime: unexpected,
    activateHosted: unexpected,
  }
  await assert.rejects(executeDeploymentSetup(testProfile, "   ", ops), /must not be empty/)

  const originalFetch = globalThis.fetch
  let fetches = 0
  globalThis.fetch = async () => {
    fetches += 1
    return new Response(JSON.stringify({
      setup: { id: "setup-1", status: "active", stage: "future_unknown_stage", version: 1, operationKeys: {} },
    }), { status: 200, headers: { "content-type": "application/json" } })
  }
  try {
    await assert.rejects(
      executeDeploymentSetup(testProfile, "setup-1", ops),
      /unsupported stage future_unknown_stage/,
    )
    assert.equal(fetches, 1)
  } finally {
    globalThis.fetch = originalFetch
  }
})

test("machine allocation API rejects blank args and malformed ControlPlane results", async () => {
  const neverClient = { send: async () => { throw new Error("should not send") } } as unknown as LocalIpcClient
  await assert.rejects(acquireMachineAllocation(neverClient, "   ", "req-1"), /non-empty capability revision/)
  await assert.rejects(acquireMachineAllocation(neverClient, "rev-1", "   "), /non-empty capability revision/)
  await assert.rejects(getMachineAllocation(neverClient, "   "), /non-empty allocation reference/)

  const badClient = { send: async () => ({ ControlPlane: { result: null } }) } as unknown as LocalIpcClient
  await assert.rejects(machineAllocationRequest(badClient, { action: "capabilities" }), /unexpected connected-service response/)
})

test("getKernelInventory rejects missing snapshot or relay_status cleanly", async () => {
  const missingSnap = { send: async () => ({ RoomListSnapshot: { snapshot: null } }) } as unknown as LocalIpcClient
  await assert.rejects(getKernelInventory(missingSnap), /unexpected room list snapshot/)

  const missingRelay = { send: async () => ({ RoomListSnapshot: { snapshot: { schema_version: 1 } } }) } as unknown as LocalIpcClient
  await assert.rejects(getKernelInventory(missingRelay), /missing relay_status/)
})

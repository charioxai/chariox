// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { copyProviderAccount, type ProviderAccountCopyOffer } from "./copy.js"

const offer: ProviderAccountCopyOffer = {
  source_kernel_id: "source", source_machine_id: "machine", source_label: "Source",
  source_key_thumbprint: "source-key", target_kernel_id: "target",
  provider: "claude", account_profile: "profile", label: "Account",
}
const expiresAt = Date.now() + 600_000
const wait = { operation_id: "operation", source_kernel_id: "source", target_kernel_id: "target", target_label: "Target", expires_at_ms: expiresAt }

test("a matching waiting receipt is an in-progress account copy", async () => {
  const requests: unknown[] = []
  let result: unknown
  await assert.doesNotReject(async () => {
    result = await copyProviderAccount({ send: async request => {
      requests.push(request)
      return { ProviderAccountCopyWaiting: { wait } }
    } }, offer, "operation")
  }, "the copy boundary must accept the receiving-Vault waiting contract")
  assert.deepEqual(result, { operationId: "operation", sourceKernelId: "source", targetKernelId: "target", expiresAt })
  assert.equal(requests.length, 1)
  assert.deepEqual(requests[0], { CopyProviderAccountFromKernel: {
    provider: "claude", account_profile: "profile", source_kernel_id: "source",
    source_key_thumbprint: "source-key", operation_id: "operation", replace: false,
  } })
})

test("waiting receipts must match the operation and both kernels", async () => {
  for (const invalid of [
    { ...wait, operation_id: "other" }, { ...wait, source_kernel_id: "other" },
    { ...wait, target_kernel_id: "other" }, { ...wait, expires_at_ms: Number.NaN },
  ]) {
    await assert.rejects(copyProviderAccount({ send: async () => ({ ProviderAccountCopyWaiting: { wait: invalid } }) }, offer, "operation"), /did not confirm/)
  }
})

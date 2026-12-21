// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { KernelRefusal } from "../platform/kernel-link.js"
import { createTargetVault, LaunchVaultFailed, openSourceVault, targetVaultCreated } from "./launch-vault.js"

// MP-08 / MP-09 / MP-10 / MP-11: a locked uncertain target is not an absent Vault.
const refusal = (code: string) => Object.assign(new KernelRefusal(code), {code})
const locked = {CredentialVaultStatus: {status: {unlocked: false}, unlock: {durations: [{kind: "once"}, {kind: "minutes", minutes: 60}, {kind: "until_kernel_stops"}], default: {kind: "minutes", minutes: 60}}}}
const volatile = {CredentialVaultStatus: {status: {path: "", unlocked: true}, unlock: {durations: [{kind: "once"}], default: {kind: "once"}}}}

test("uncertain Reuse creation asks for a passphrase when the target is locked", async () => {
  await assert.rejects(targetVaultCreated({send: async () => locked as never}, {kind: "reuse"}), error => error instanceof LaunchVaultFailed)
})

test("a missing reused target Vault permits creation after reconciliation", async () => {
  assert.equal(await targetVaultCreated({send: async request => {
    if ("GetCredentialVaultStatus" in request) return locked as never
    throw refusal("vault_awaiting_passphrase")
  }}, {kind: "reuse"}, "source phrase"), false)
})

test("a wrong reused target passphrase keeps the owner field available without creating again", async () => {
  await assert.rejects(targetVaultCreated({send: async request => {
    if ("GetCredentialVaultStatus" in request) return locked as never
    throw refusal("vault_passphrase_wrong")
  }}, {kind: "reuse"}, "wrong phrase"), error => error instanceof LaunchVaultFailed)
})

test("a transport loss while reconciling the target stays uncertain", async () => {
  const lost = Error("Connection lost")
  await assert.rejects(targetVaultCreated({send: async () => {throw lost}}, {kind: "reuse"}), error => error === lost)
})

test("a volatile source Vault opens without a passphrase and skips target Vault sealing on vault_not_chariox_encrypted", async () => {
  const result = await openSourceVault({send: async () => volatile as never}, "worker", undefined)
  assert.deepEqual(result, {volatile: true})
  let dispatched = 0, targetCalls = 0
  const created = await createTargetVault(
    {source: {send: async () => { throw refusal("vault_not_chariox_encrypted") }}, target: {send: async () => { targetCalls++; return {} as never }}},
    {kind: "reuse"},
    {kernelId: "k2", relayPublicKey: "pk"},
    () => { dispatched++ },
  )
  assert.equal(created, false)
  assert.equal(dispatched, 0)
  assert.equal(targetCalls, 0)
})

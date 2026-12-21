// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "../store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { applyDirectory, applyLinkStatus, noKernels, type KernelsState } from "../navigator/kernels-store.js"
import { ProviderAccountsRegistry } from "./registry.js"
import { ProviderAccountsModel } from "./model.js"

const k1 = "k1" as KernelId
const k2 = "k2" as KernelId
const item = (link: KernelsState["byId"][string]["link"]): KernelsState => applyLinkStatus(applyDirectory(noKernels, [{ kernelId: k1, displayName: "Mac", issuer: "cloud", presence: "online" }]), k1, link)


test("WT-12 one account model per machine, kept across switches, sending on the machine's shared connection", async () => {
  const kernels = createStore(item({ state: "ready", protocol: 567 }))
  const sent: unknown[] = []
  const registry = new ProviderAccountsRegistry({ kernels, watchKernelResource: () => () => {}, relayPublicKey: async () => "key", requestKernel: async (id, request) => { sent.push([id, request]); return { ProviderAccountProfilesListed: { profiles: [] } } } })
  const model = registry.forKernel(k1, ProviderAccountsModel)
  assert.equal(registry.forKernel(k1, ProviderAccountsModel), model)
  await model.refresh()
  assert.deepEqual(sent, [[k1, { ListProviderAccountProfiles: { provider: null } }]])
  kernels.update(() => item({ state: "ready", protocol: 100 }))
  await assert.rejects(model.refresh(), /Update the machine/)
  registry.close()
  await assert.rejects(model.refresh(), /Reopen Accounts/)
})

test("Landing 8 item 3: a machine gets its Vault from the open Vault of another by sealing there and creating here", async () => {
  const kernels = createStore(item({ state: "ready", protocol: 1100 }))
  const sent: [string, Record<string, unknown>][] = []
  const registry = new ProviderAccountsRegistry({
    kernels,
    watchKernelResource: () => () => {},
    relayPublicKey: async id => { assert.equal(id, k2); return "relay-key-of-k2" },
    requestKernel: async (id, request) => {
      sent.push([id, request])
      if ("SealCredentialVaultKey" in request) return { CredentialVaultKeySealed: { seed: { sealed: "opaque" } } }
      if ("CreateCredentialVault" in request) return { CredentialVaultUnlocked: { status: { unlocked: true }, action: "created" } }
      return { CredentialVaultStatus: { status: { unlocked: true }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } } }
    },
  })
  assert.deepEqual(await registry.createVaultLike(k1, k2, "Linux box"), { ok: true, current: true })
  assert.deepEqual(sent.filter(([, request]) => !("GetCredentialVaultStatus" in request)), [
    [k1, { SealCredentialVaultKey: { targetKernelId: k2, targetPublicKey: "relay-key-of-k2" } }],
    [k2, { CreateCredentialVault: { origin: { kind: "seed", seed: { sealed: "opaque" } } } }],
  ])
})

test("Landing 8 item 3: a source Vault that locked meanwhile creates nothing on the target", async () => {
  const kernels = createStore(item({ state: "ready", protocol: 1100 }))
  const sent: string[] = []
  const registry = new ProviderAccountsRegistry({
    kernels,
    watchKernelResource: () => () => {}, relayPublicKey: async () => "key",
    requestKernel: async (_id, request) => { sent.push(Object.keys(request)[0]!); throw Object.assign(new Error("locked"), { code: "vault_locked" }) },
  })
  const outcome = await registry.createVaultLike(k1, k2, "Linux box")
  assert.ok(!outcome.ok)
  assert.deepEqual(sent, ["SealCredentialVaultKey"])
})

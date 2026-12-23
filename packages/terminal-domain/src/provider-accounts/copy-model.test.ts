// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { ProviderAccountCopyModel } from "./copy-model.js"
import type { CopyProgress, ProviderAccountCopyOffer } from "./copy.js"
import type { ProviderAccountPort } from "./types.js"

const offer = (profile: string, source = "Studio Mac"): ProviderAccountCopyOffer => ({ source_kernel_id: "mac", source_machine_id: "m", source_label: source, source_key_thumbprint: "t", target_kernel_id: "home", provider: "claude", account_profile: profile, label: profile })
const refusal = (code: string, message = code) => Object.assign(new Error(message), { code })

function harness(protocol = 1018) {
  const requests: Record<string, Record<string, unknown>>[] = []
  const state = { locked: false, offers: [offer("zeta"), offer("alpha")], copyFailure: null as Error | null }
  const watches = new Map<KernelId, (update: readonly CopyProgress[]) => void>()
  const port: ProviderAccountPort = {
    kernelRef: "home", currentKernelRef: () => "home", protocolVersion: protocol,
    send: async request => {
      const r = request as Record<string, Record<string, unknown>>
      requests.push(r)
      if ("ListProviderAccountCopyOffers" in r) return { ProviderAccountCopyOffers: { offers: state.offers } }
      if ("CopyProviderAccountFromKernel" in r) {
        if (state.copyFailure) throw state.copyFailure
        const body = r.CopyProviderAccountFromKernel!
        if (state.locked) return { ProviderAccountCopyWaiting: { wait: {
          operation_id: body.operation_id, target_kernel_id: "home", source_kernel_id: "mac", expires_at_ms: Date.now() + 600_000,
        } } }
        return { ProviderAccountCopied: { receipt: { operation_id: body.operation_id, target_kernel_id: "home", source_profile_id: body.account_profile } } }
      }
      throw Error("Unexpected request")
    },
  }
  return { model: new ProviderAccountCopyModel("home" as KernelId, port, (kernel, update) => { watches.set(kernel, update); return () => { watches.delete(kernel) } }), state, requests, watches }
}
const names = (h: ReturnType<typeof harness>) => h.model.state.get().offers.map(entry => entry.offer.account_profile)

test("account copy waits require protocol 1018 before requesting offers", async () => {
  const h = harness(1017)
  await h.model.refresh()
  assert.deepEqual(h.requests, [], "the previous protocol cannot settle this waiting-copy contract")
  assert.deepEqual(names(h), [])
})

test("account copy on protocol 1018 lists the receiving kernel's offers", async () => {
  const h = harness(1018)
  await h.model.refresh()
  assert.deepEqual(names(h), ["alpha", "zeta"])
  assert.equal(h.requests.filter(request => "ListProviderAccountCopyOffers" in request).length, 1)
})

test("offers keep the order they first appeared in and a new offer is added at the end", async () => {
  const h = harness(); await h.model.refresh()
  assert.deepEqual(names(h), ["alpha", "zeta"])
  h.state.offers = [offer("zeta"), offer("beta"), offer("alpha")]
  await h.model.refresh()
  assert.deepEqual(names(h), ["alpha", "zeta", "beta"])
})

test("the source settles the copy after the receiving Vault opens", async () => {
  const h = harness(); await h.model.refresh()
  h.state.locked = true
  const copying = h.model.copy(offer("alpha"))
  await new Promise(resolve => setImmediate(resolve))
  assert.equal(h.model.state.get().offers[0]?.status, "waiting")
  const [watch] = h.watches.keys()
  assert.equal(watch, "mac")
  const operationId = String(h.requests.find(r => r.CopyProviderAccountFromKernel)?.CopyProviderAccountFromKernel?.operation_id)
  h.watches.get(watch!)?.([{ kind: "copied", operationId, targetKernelId: "home", sourceProfileId: "alpha" }])
  assert.deepEqual(await copying, { kind: "copied" })
  assert.equal(h.requests.filter(r => r.CopyProviderAccountFromKernel).length, 1)
  assert.equal(h.watches.size, 0)
})

test("cancelling the target notice settles the source copy and frees the offer", async () => {
  const h = harness(); await h.model.refresh()
  h.state.locked = true
  const copy = h.model.copy(offer("alpha"))
  await new Promise(resolve => setImmediate(resolve))
  const operationId = String(h.requests.find(r => r.CopyProviderAccountFromKernel)?.CopyProviderAccountFromKernel?.operation_id)
  h.watches.get("mac" as KernelId)?.([{ kind: "failed", operationId, code: "provider_account_copy_cancelled" }])
  assert.equal((await copy).kind, "failed")
  assert.equal(h.model.state.get().offers[0]?.status, "idle")
  h.state.locked = false
  assert.equal((await h.model.copy(offer("alpha"))).kind, "copied")
  assert.notEqual(h.requests.at(-1)?.CopyProviderAccountFromKernel?.operation_id, operationId)
})

test("a recoverable copy refusal retains the operation for a repaired retry", async () => {
  const h = harness(); await h.model.refresh()
  h.state.locked = false
  h.state.copyFailure = refusal("provider_account_copy_unavailable")
  assert.equal((await h.model.copy(offer("alpha"))).kind, "failed")
  h.state.copyFailure = null
  assert.deepEqual(await h.model.copy(offer("alpha")), { kind: "copied" })
  const ids = h.requests.filter(request => request.CopyProviderAccountFromKernel).map(request => request.CopyProviderAccountFromKernel!.operation_id)
  assert.equal(ids.length, 2)
  assert.equal(ids[0], ids[1], "only the kernel's terminal cancellation starts a fresh operation")
})

test("a source Vault refusal identifies the machine that must be unlocked", async () => {
  const h = harness(); await h.model.refresh()
  h.state.copyFailure = refusal("provider_account_copy_vault_locked")
  assert.deepEqual(await h.model.copy(offer("alpha")), { kind: "source_locked" })
})

test("a login the kernel offers again after it was copied can be copied again", async () => {
  const h = harness(); await h.model.refresh()
  h.state.locked = false
  assert.deepEqual(await h.model.copy(offer("alpha")), { kind: "copied" })
  h.state.offers = [offer("zeta")]
  await h.model.refresh()
  assert.deepEqual(await h.model.copy(offer("alpha")), { kind: "busy" }, "still copied while the kernel does not offer it")
  // The local account was removed, so the kernel offers the login again.
  h.state.offers = [offer("zeta"), offer("alpha")]
  await h.model.refresh()
  assert.deepEqual(await h.model.copy(offer("alpha")), { kind: "copied" })
  assert.equal(h.requests.filter(r => "CopyProviderAccountFromKernel" in r).length, 2)
})

test("a local link offer does not hide other machines' logins", async () => {
  const h = harness()
  h.state.offers.unshift({ ...offer("local"), source_kernel_id: "home" })
  await h.model.refresh()
  assert.deepEqual(names(h), ["alpha", "zeta"])
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { type KernelId, type ProviderAccountPort } from "../index.js"
import { KernelVaultModel } from "../provider-accounts/index.js"
import { ProviderAccountCopyModel } from "../provider-accounts/copy-model.js"

import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"

const offer = { source_kernel_id: "mac", source_machine_id: "m", source_label: "Studio Mac", source_key_thumbprint: "t", target_kernel_id: "home", provider: "claude", account_profile: "work", label: "Work" }

/** What the real browser transport raises: its message carries the code and retry flag after the sentence. */
function portAnswering(failure: BrowserKernelRequestError, kind: "UnlockCredentialVault" | "CopyProviderAccountFromKernel"): ProviderAccountPort {
  return {
    kernelRef: "home", currentKernelRef: () => "home", protocolVersion: 1018,
    send: async request => {
      const name = Object.keys(request as object)[0]
      if (name === kind) throw failure
      if (name === "ListProviderAccountCopyOffers") return { ProviderAccountCopyOffers: { offers: [offer] } }
      if (name === "GetCredentialVaultStatus") return { CredentialVaultStatus: { status: { unlocked: true }, unlock: { durations: [{ kind: "once" }, { kind: "minutes", minutes: 30 }, { kind: "minutes", minutes: 60 }, { kind: "until_kernel_stops" }], default: { kind: "minutes", minutes: 60 } } } }
      throw Error("Unexpected request")
    },
  }
}

test("a Vault unlock refusal from the real browser transport shows its sentence without the transport diagnostics", async () => {
  const failure = new BrowserKernelRequestError({ message: "Too many wrong passphrases. Try again in 30 seconds.", code: "vault_unlock_rate_limited", retryable: true })
  assert.match(failure.message, /code=vault_unlock_rate_limited retryable=true/)
  assert.deepEqual(await new KernelVaultModel("home" as KernelId, portAnswering(failure, "UnlockCredentialVault")).unlock("guess", { kind: "once" }, "settings", "Home"), { ok: false, message: "Too many wrong passphrases. Try again in 30 seconds." })
})

test("a copy refusal from the real browser transport shows its sentence without the transport diagnostics", async () => {
  const failure = new BrowserKernelRequestError({ message: "The target kernel is unavailable; reconnect it and retry.", code: "provider_account_copy_unavailable", retryable: true })
  const model = new ProviderAccountCopyModel("home" as KernelId, portAnswering(failure, "CopyProviderAccountFromKernel"), () => () => {})
  await model.refresh()
  const discovered = model.state.get().offers[0]?.offer
  assert.deepEqual(discovered, offer, "the protocol-supported discovery path supplies the actual copy offer")
  assert.ok(discovered)
  assert.deepEqual(await model.copy(discovered), { kind: "failed", message: "The target kernel is unavailable; reconnect it and retry." })
})

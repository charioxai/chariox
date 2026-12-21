// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { ProviderAccountCopyModel } from "./copy-model.js"
import type { ProviderAccountCopyOffer } from "./copy.js"
import type { ProviderAccountPort } from "./types.js"

test("ProviderAccountCopyModel.refresh reconciles existing offers in O(N) via Map instead of O(N^2) find", async () => {
  const count = 60
  let profileReads = 0
  const makeOffers = (track: boolean): ProviderAccountCopyOffer[] => Array.from({ length: count }, (_, i) => {
    const profile = `profile-${String(i).padStart(3, "0")}`
    const offer = {
      source_kernel_id: "mac",
      source_machine_id: "m",
      source_label: "Studio Mac",
      source_key_thumbprint: "t",
      target_kernel_id: "home",
      provider: "claude",
      label: profile,
    }
    Object.defineProperty(offer, "account_profile", {
      enumerable: true,
      get() {
        if (track) profileReads += 1
        return profile
      },
    })
    return offer as unknown as ProviderAccountCopyOffer
  })

  let secondRefresh = false
  const port: ProviderAccountPort = {
    kernelRef: "home",
    currentKernelRef: () => "home",
    protocolVersion: 1018,
    send: async request => {
      if ("ListProviderAccountCopyOffers" in (request as Record<string, unknown>)) {
        return { ProviderAccountCopyOffers: { offers: makeOffers(secondRefresh) } }
      }
      throw Error("Unexpected request")
    },
  }
  const model = new ProviderAccountCopyModel("home" as KernelId, port, () => () => {})
  try {
    await model.refresh()
    assert.equal(model.state.get().offers.length, count)

    secondRefresh = true
    await model.refresh()
    assert.equal(model.state.get().offers.length, count)
    assert.ok(profileReads <= count * 3, `expected <= ${count * 3} incoming account_profile reads (O(N)), got ${profileReads}`)
  } finally {
    model.close()
  }
})

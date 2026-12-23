// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import * as providerRequestsForSetup from "./provider-requests.js"
import assert from "node:assert/strict"
import test from "node:test"

import {
  getProviderCatalogRequest,
  importNativeProviderAccountProfileRequest,
  kernelSupportsProviderAccounts,
  kernelSupportsProviderLoginMethod,
  kernelSupportsNativeProviderAccountImport,
  launchProviderRunRequest,
  setLaunchModelNormalizer,
  startProviderLoginRequest,
} from "./provider-requests.js"

test("provider catalog requests retain the legacy shape before protocol 267", () => {
  assert.deepEqual(getProviderCatalogRequest(266), { GetProviderCatalog: null })
  assert.deepEqual(getProviderCatalogRequest(null), { GetProviderCatalog: {} })
})

test("provider catalog requests include account and execution scope at protocol 267", () => {
  assert.deepEqual(getProviderCatalogRequest(267, {
    provider: "codex",
    accountProfile: "work",
    executionLocation: { kind: "worker", kernel_ref: "worker-1" },
  }), {
    GetProviderCatalog: {
      provider: "codex",
      account_profiles: { codex: "work" },
      execution_location: { kind: "worker", kernel_ref: "worker-1" },
    },
  })
})

test("provider account controls require protocol 267", () => {
  assert.equal(kernelSupportsProviderAccounts(undefined), false)
  assert.equal(kernelSupportsProviderAccounts(266), false)
  assert.equal(kernelSupportsProviderAccounts(267), true)
})

test("provider login carries an explicit native enrollment method", () => {
  assert.deepEqual(startProviderLoginRequest("opencode", "work", "opencode_go_api_key", 275), {
    StartProviderLogin: {
      provider: "opencode",
      account_profile: "work",
      method: "opencode_go_api_key",
    },
  })
  assert.deepEqual(startProviderLoginRequest("claude", "work"), {
    StartProviderLogin: { provider: "claude", account_profile: "work" },
  })
})

test("provider login method emission requires the protocol that introduced it", () => {
  assert.equal(kernelSupportsProviderLoginMethod(274), false)
  assert.equal(kernelSupportsProviderLoginMethod(275), true)
  assert.throws(
    () => startProviderLoginRequest("opencode", "work", "opencode_go_api_key", 274),
    /requires machine protocol 275 or newer/,
  )
  assert.deepEqual(startProviderLoginRequest("opencode", "work", null, 274), {
    StartProviderLogin: { provider: "opencode", account_profile: "work" },
  })
})

test("native provider account import requires protocol 284 and sends no client path", () => {
  assert.equal(kernelSupportsNativeProviderAccountImport(undefined), false)
  assert.equal(kernelSupportsNativeProviderAccountImport(283), false)
  assert.equal(kernelSupportsNativeProviderAccountImport(284), true)
  assert.deepEqual(importNativeProviderAccountProfileRequest("claude", 284), {
    ImportNativeProviderAccountProfile: { provider: "claude" },
  })
  assert.throws(
    () => importNativeProviderAccountProfileRequest("claude", 283),
    /requires machine protocol 284 or newer/,
  )
})

test("Claude setup-token capture has no credential input and rejects old machines", () => {
  assert.deepEqual(providerRequestsForSetup.runClaudeSetupTokenRequest("work", true, 411, "session-1"), {
    SetProviderAccountCredential: { provider: "claude", account_profile: "work", value: "", run: true, overwrite: true, session_id: "session-1" },
  })
  assert.throws(() => providerRequestsForSetup.runClaudeSetupTokenRequest("work", false, 410), /protocol 411/)
})

test("launchProviderRunRequest normalizes model ids via the registered normalizer for any first-party provider", (t) => {
  const hostsThirdParty = new Set(["opencode"])
  setLaunchModelNormalizer((model, provider) =>
    hostsThirdParty.has(provider) || !model.startsWith(`${provider}/`) ? model : model.slice(provider.length + 1),
  )
  t.after(() => setLaunchModelNormalizer(null))

  assert.equal(launchProviderRunRequest("s1", "codex", "default", "codex/gpt-5.5", "").LaunchProviderRun.model, "gpt-5.5")
  assert.equal(launchProviderRunRequest("s1", "antigravity", "default", "antigravity/gemini-4", "").LaunchProviderRun.model, "gemini-4")
  assert.equal(launchProviderRunRequest("s1", "fifth", "default", "fifth/fifth-1", "").LaunchProviderRun.model, "fifth-1")
  assert.equal(launchProviderRunRequest("s1", "opencode", "default", "opencode/gpt-5.4", "").LaunchProviderRun.model, "opencode/gpt-5.4")
})

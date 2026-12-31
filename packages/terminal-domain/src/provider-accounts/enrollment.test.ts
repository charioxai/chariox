// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { startProviderLoginRequest } from "@chariox/kernel-transport/provider-account-requests"
import {
  enrollProviderAccount,
  providerLoginAuthorizationUrl,
  providerLoginMethodOptions,
  providerLoginTerminalText,
  providerLoginVaultEntries,
  providerLoginVaultOrigin,
} from "./enrollment.js"
import {
  clearProviderRegistry,
  readProviderRegistry,
  setProviderRegistry,
} from "../launch/provider-catalog.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { providerAccountFailure } from "./failure.js"
import type { VaultEntry } from "../vault/entries.js"

test("enrollment starts login for the exact newly created profile and chosen method", async () => {
  const requests: unknown[] = []
  const result = await enrollProviderAccount({
    currentKernelRef: () => "kernel-a",
    kernelRef: "kernel-a",
    protocolVersion: 287,
    send: async (request) => {
      requests.push(request)
      return requests.length === 1
        ? { ProviderAccountProfile: { profile: { provider: "codex", profile_id: "opaque-new" } } }
        : { ProviderLoginStarted: { login: { provider: "codex", account_profile: "opaque-new", login_kind: "chatgptDeviceCode" } } }
    },
  }, { provider: "codex", label: "Second", method: "device_code" })

  assert.deepEqual(requests, [
    { CreateProviderAccountProfile: { provider: "codex", label: "Second" } },
    { StartProviderLogin: { provider: "codex", account_profile: "opaque-new", method: "device_code" } },
  ])
  assert.equal(result.login.account_profile, "opaque-new")
  assert.equal(result.kernelRef, "kernel-a")
})

test("enrollment never sends a created profile id to a replacement machine", async () => {
  let kernelRef = "kernel-a"
  let sends = 0
  await assert.rejects(() => enrollProviderAccount({
    currentKernelRef: () => kernelRef,
    kernelRef,
    protocolVersion: 287,
    send: async () => {
      sends += 1
      kernelRef = "kernel-b"
      return { ProviderAccountProfile: { profile: { provider: "claude", profile_id: "opaque-new" } } }
    },
  }, { provider: "claude", label: "Other", method: "terminal" }), /connected machine changed/)
  assert.equal(sends, 1)
})

test("Claude has one sign-in: the account's own login runs all of its agents", (t) => {
  registerRecordedKernelProviders()
  t.after(registerRecordedKernelProviders)
  assert.deepEqual(providerLoginMethodOptions("claude").map((option) => option.value), ["terminal"])
  assert.deepEqual(providerLoginMethodOptions("claude", "setup_token").map((option) => option.value), ["setup_token", "terminal"])
  assert.deepEqual(providerLoginMethodOptions("claude", "terminal").map((option) => option.value), ["terminal", "setup_token"])
  assert.deepEqual(providerLoginMethodOptions("codex").map((option) => option.value), ["device_code"])
  assert.equal(providerLoginMethodOptions("opencode")[0]?.value, "opencode_go_api_key")
  assert.deepEqual(providerLoginMethodOptions("acme"), [{ value: "", label: "Provider sign-in" }])
})

test("protocol 1137: older kernels without login_methods fall back cleanly and invented providers work with zero page edits", (t) => {
  t.after(registerRecordedKernelProviders)
  clearProviderRegistry()
  // Older kernel omits login_methods: simple default button, omits `method` on the wire so the kernel picks its own default, and exposes no wrong Vault origin.
  setProviderRegistry(readProviderRegistry({
    codex: { provider: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex" }], hosts_third_party_models: false },
  })!)
  assert.deepEqual(providerLoginMethodOptions("codex"), [{ value: "", label: "Provider sign-in" }])
  assert.deepEqual(
    startProviderLoginRequest("codex", "default", providerLoginMethodOptions("codex")[0]!.value, 1124),
    { StartProviderLogin: { provider: "codex", account_profile: "default" } },
  )
  assert.equal(providerLoginVaultOrigin("codex", "device_code"), null)

  // Invented provider advertised by a 1137+ kernel appears with its own methods, preference order and Vault origin.
  setProviderRegistry(readProviderRegistry({
    acme: {
      provider: "acme",
      display_name: "Acme",
      backends: [{ id: "acme", label: "Acme" }],
      hosts_third_party_models: false,
      login_methods: [
        { value: "acme_key", label: "Acme API key", vault_origin: "https://acme.example" },
        { value: "acme_token", label: "Acme one-year token", only_when_preferred: true },
        { value: "terminal", label: "Acme CLI login" },
      ],
      reports_usage_meters: false,
    },
  })!)
  assert.deepEqual(providerLoginMethodOptions("acme"), [
    { value: "acme_key", label: "Acme API key" },
    { value: "terminal", label: "Acme CLI login" },
  ])
  assert.deepEqual(providerLoginMethodOptions("acme", "acme_token").map((option) => option.value), ["acme_token", "acme_key", "terminal"])
  assert.equal(providerLoginVaultOrigin("acme", "acme_key"), "https://acme.example")
  assert.equal(providerLoginVaultOrigin("acme", "terminal"), null)

  // A second older kernel joining the same session does not erase a 1137 kernel's login_methods.
  setProviderRegistry(readProviderRegistry({
    acme: { provider: "acme", display_name: "Acme", backends: [{ id: "acme", label: "Acme" }], hosts_third_party_models: false },
  })!)
  assert.deepEqual(providerLoginMethodOptions("acme"), [
    { value: "acme_key", label: "Acme API key" },
    { value: "terminal", label: "Acme CLI login" },
  ])
  assert.equal(providerLoginVaultOrigin("acme", "acme_key"), "https://acme.example")
})

test("terminal login output is shown without control sequences and exposes its authorization URL", () => {
  const raw = "\x1b7\x1b[r\x1b8\x1b[?25l\x1b(B\x1b[38;5;174mWelcome\x1b[9Gto\x1b[12GClaude\x1b[1CCode\x1b[39m\r\n\x1b[2K\x1b[1GBrowser didn't open? Use the url below to sign in\r\n\x1b]8;id=a;https://claude.ai/oauth/authorize?code=true&client_id=abc&state=xyz\x07\x1b[36mhttps://claude.ai/oauth/authorize?code=true&client_id=abc&state=xyz\x1b[39m\x1b]8;;\x07\r\n\x1b[2GPaste\x1b[8Gcode here if prompted >"
  const text = providerLoginTerminalText(raw)
  assert.doesNotMatch(text, /\x1b/)
  assert.match(text, /Welcome to Claude Code/)
  assert.match(text, /Paste code here if prompted >/)
  assert.equal(providerLoginAuthorizationUrl(text), "https://claude.ai/oauth/authorize?code=true&client_id=abc&state=xyz")
  assert.equal(providerLoginAuthorizationUrl("no link yet"), null)
})

test("MP-08 / MP-11 enrollment refuses a stale machine before creating an account", async () => {
  let sends = 0
  await assert.rejects(enrollProviderAccount({ kernelRef: "a", currentKernelRef: () => "b", protocolVersion: 567, send: async () => { sends++; return { ProviderAccountProfile: { profile: { provider: "codex", profile_id: "new" } } } } }, { provider: "codex", label: "New", method: "device_code" }), /machine changed/)
  assert.equal(sends, 0)
})

test("MP-08 / MP-11 enrollment rejects a login returned for a different profile", async () => {
  let sends = 0
  await assert.rejects(enrollProviderAccount({ kernelRef: "a", currentKernelRef: () => "a", protocolVersion: 567, send: async () => ++sends === 1 ? { ProviderAccountProfile: { profile: { provider: "codex", profile_id: "new" } } } : { ProviderLoginStarted: { login: { provider: "codex", account_profile: "other", login_kind: "chatgptDeviceCode" } } } }, { provider: "codex", label: "New", method: "device_code" }), /provider login response/)
})

test("only the OpenCode API-key sign-ins take a Vault entry, bound to opencode.ai", (t) => {
  registerRecordedKernelProviders()
  t.after(registerRecordedKernelProviders)
  assert.equal(providerLoginVaultOrigin("opencode", "opencode_go_api_key"), "https://opencode.ai")
  assert.equal(providerLoginVaultOrigin("opencode", "opencode_zen_api_key"), "https://opencode.ai")
  assert.equal(providerLoginVaultOrigin("opencode", "terminal"), null)
  assert.equal(providerLoginVaultOrigin("opencode", null), null)
  assert.equal(providerLoginVaultOrigin("codex", "opencode_go_api_key"), null)
})

test("the offered Vault entries are the owner's secrets bound to exactly that site", () => {
  const entry = (id: string, extra: Partial<VaultEntry>): VaultEntry => ({ id, name: id, kind: "API key", hosts: [], uses: ["browser"], ownerCreated: true, usage: "https://opencode.ai", commandVariable: null, editableUse: null, paymentCard: null, vaultKey: id, creator: "You", provider: null, roomId: null, createdAt: 1, updatedAt: 1, ...extra })
  const offered = providerLoginVaultEntries([
    entry("key", {}), entry("password", { kind: "Password" }), entry("other-site", { usage: "https://github.com" }), entry("totp", { kind: "2FA code" }),
    entry("agent-made", { ownerCreated: false, kind: "Generated password" }), entry("card", { kind: "Payment card", usage: "Asks before every payment" }),
  ], "https://opencode.ai")
  assert.deepEqual(offered.map(item => item.id), ["key", "password"])
})

test("row 1809: providerAccountFailure preserves plain-word provider_account_in_use refusal naming the Room", () => {
  const message = "An agent in Room Design still uses this account. Choose another account for it or delete the agent first."
  assert.equal(providerAccountFailure({ code: "provider_account_in_use", message }), message)
  // The kernel link adds its own code behind the sentence.
  assert.equal(providerAccountFailure({ code: "provider_account_in_use", message: `${message} (code=provider_account_in_use retryable=false)` }), message)
})

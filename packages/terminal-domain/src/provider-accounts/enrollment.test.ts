// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import {
  enrollProviderAccount,
  providerLoginAuthorizationUrl,
  providerLoginMethodOptions,
  providerLoginTerminalText,
  providerLoginVaultEntries,
  providerLoginVaultOrigin,
} from "./enrollment.js"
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
      if ("ListProviderAccountProfiles" in (request as object)) return { ProviderAccountProfilesListed: { profiles: [] } }
      return "CreateProviderAccountProfile" in (request as object)
        ? { ProviderAccountProfile: { profile: { provider: "codex", profile_id: "opaque-new" } } }
        : { ProviderLoginStarted: { login: { provider: "codex", account_profile: "opaque-new", login_kind: "chatgptDeviceCode" } } }
    },
  }, { provider: "codex", label: "Second", method: "device_code" })

  assert.deepEqual(requests, [
    { ListProviderAccountProfiles: { provider: null } },
    { CreateProviderAccountProfile: { provider: "codex", label: "Second" } },
    { StartProviderLogin: { provider: "codex", account_profile: "opaque-new", method: "device_code" } },
  ])
  assert.equal(result.login.account_profile, "opaque-new")
  assert.equal(result.kernelRef, "kernel-a")
})

test("enrollment never sends a created profile id to a replacement machine", async () => {
  let kernelRef = "kernel-a"
  const sent: string[] = []
  await assert.rejects(() => enrollProviderAccount({
    currentKernelRef: () => kernelRef,
    kernelRef,
    protocolVersion: 287,
    send: async request => {
      sent.push(Object.keys(request as object)[0]!)
      if ("ListProviderAccountProfiles" in (request as object)) return { ProviderAccountProfilesListed: { profiles: [] } }
      kernelRef = "kernel-b"
      return { ProviderAccountProfile: { profile: { provider: "claude", profile_id: "opaque-new" } } }
    },
  }, { provider: "claude", label: "Other", method: "terminal" }), /connected machine changed/)
  assert.deepEqual(sent, ["ListProviderAccountProfiles", "CreateProviderAccountProfile"])
})

test("Claude has one sign-in: the account's own login runs all of its agents", () => {
  assert.deepEqual(providerLoginMethodOptions("claude").map((option) => option.value), ["terminal"])
  assert.deepEqual(providerLoginMethodOptions("codex").map((option) => option.value), ["device_code"])
  assert.equal(providerLoginMethodOptions("opencode")[0]?.value, "opencode_go_api_key")
  assert.deepEqual(providerLoginMethodOptions("acme"), [{ value: "terminal", label: "Provider sign-in" }])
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
  await assert.rejects(enrollProviderAccount({
    kernelRef: "a",
    currentKernelRef: () => "a",
    protocolVersion: 567,
    send: async request => {
      if ("ListProviderAccountProfiles" in (request as object)) return { ProviderAccountProfilesListed: { profiles: [] } }
      if ("CreateProviderAccountProfile" in (request as object)) return { ProviderAccountProfile: { profile: { provider: "codex", profile_id: "new" } } }
      if ("StartProviderLogin" in (request as object)) return { ProviderLoginStarted: { login: { provider: "codex", account_profile: "other", login_kind: "chatgptDeviceCode" } } }
      return { ProviderAccountProfileDataDeleted: { profile: { provider: "codex", profile_id: "new" } } }
    },
  }, { provider: "codex", label: "New", method: "device_code" }), /provider login response/)
})

test("only the OpenCode API-key sign-ins take a Vault entry, bound to opencode.ai", () => {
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

test("row 1809: a failed start of the sign-in deletes the account only when this call made it", async () => {
  const startError = Object.assign(new Error("codex not found"), { code: "provider_executable_not_found" })
  const account = (profile_id: string) => ({ owner_user_id: "local", provider: "codex", profile_id, label: "Work", origin: "chariox_created", auth_state: "not_configured", is_default: false })
  const enroll = async (before: readonly unknown[] | null) => {
    const requests: Record<string, unknown>[] = []
    await assert.rejects(
      () => enrollProviderAccount({
        currentKernelRef: () => "kernel-a",
        kernelRef: "kernel-a",
        protocolVersion: 567,
        send: async (request) => {
          const req = request as Record<string, unknown>
          requests.push(req)
          if ("ListProviderAccountProfiles" in req) {
            if (!before) throw Error("no answer")
            return { ProviderAccountProfilesListed: { profiles: before } }
          }
          if ("CreateProviderAccountProfile" in req) return { ProviderAccountProfile: { profile: account("work") } }
          if ("StartProviderLogin" in req) throw startError
          return { ProviderAccountProfileDataDeleted: { profile: account("work") } }
        },
      }, { provider: "codex", label: "Work", method: "device_code" }),
      (err: unknown) => err === startError,
    )
    assert.deepEqual(requests.slice(1, 3), [
      { CreateProviderAccountProfile: { provider: "codex", label: "Work" } },
      { StartProviderLogin: { provider: "codex", account_profile: "work", method: "device_code" } },
    ])
    return requests.slice(3)
  }
  assert.deepEqual(await enroll([account("other")]), [
    { DeleteProviderAccountProfileData: { provider: "codex", account_profile: "work", confirmation_profile_id: "work" } },
  ], "a new account goes away again")
  assert.deepEqual(await enroll([account("other"), account("work")]), [], "an account that was there before stays")
  assert.deepEqual(await enroll(null), [], "an account stays when nobody can tell whether it is new")
})

test("row 1809: providerAccountFailure preserves plain-word provider_account_in_use refusal naming the Room", () => {
  const message = "An agent in Room Design still uses this account. Choose another account for it or delete the agent first."
  assert.equal(providerAccountFailure({ code: "provider_account_in_use", message }), message)
})

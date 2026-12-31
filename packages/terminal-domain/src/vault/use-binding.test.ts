// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { connectEntryOffers } from "../passkeys/app-connect.js"
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { providerLoginVaultEntries, providerLoginVaultOrigin } from "../provider-accounts/enrollment.js"
import { vaultEntries } from "./entries.js"
import { VaultUseError, vaultUseBinding, vaultUseErrors, vaultUseFields, vaultUseLabel } from "./use-binding.js"
import { isApiSite, looksLikeApiKey, suggestsApiKey } from "./kind-hint.js"

test("owner Use produces the same exact bindings as agent creation", () => {
  assert.deepEqual(vaultUseBinding("Password", "GitHub.com"), { target: { kind: "site", origin: "https://github.com" }, value_kind: "secret" })
  assert.deepEqual(vaultUseBinding("API key", "https://api.github.com:444"), { target: { kind: "site", origin: "https://api.github.com:444" }, value_kind: "secret" })
  const env = vaultUseBinding("Command secret", "https://api.cloudflare.com", "CLOUDFLARE_API_TOKEN")
  assert.deepEqual(env.target, { kind: "command_environment", name: "CLOUDFLARE_API_TOKEN", origin: "https://api.cloudflare.com" })
  assert.equal(vaultUseLabel(env), "CLOUDFLARE_API_TOKEN for https://api.cloudflare.com")
  const stdin = vaultUseBinding("Command secret", "api.cloudflare.com")
  assert.deepEqual(stdin.target, { kind: "command_stdin", origin: "https://api.cloudflare.com" })
  assert.equal(vaultUseLabel(stdin), "stdin for https://api.cloudflare.com")
  assert.deepEqual(vaultUseBinding("File secret", "/work/key").target, { kind: "file", path: "/work/key" })
  assert.deepEqual(vaultUseBinding("2FA code", "https://github.com").target, { kind: "totp", origin: "https://github.com" })
})

test("row 2989: vaultEntries() preserves full canonical origin in usage for OpenCode enrollment and App connect callers", (t) => {
  registerRecordedKernelProviders()
  t.after(registerRecordedKernelProviders)
  const entries = vaultEntries({
    CredentialsListed: {
      credentials: [
        {
          id: "cred-opencode",
          description: "OpenCode Go key",
          source: { type: "vault", key: "vault/opencode" },
          injection: { kind: "http" },
          allowed_uses: ["http"],
          allowed_hosts: [],
          metadata: {
            created_by_kind: "owner_api_key",
            use_binding: vaultUseBinding("API key", "https://opencode.ai"),
          },
        },
        {
          id: "cred-github",
          description: "GitHub API token",
          source: { type: "vault", key: "vault/github" },
          injection: { kind: "http" },
          allowed_uses: ["http"],
          allowed_hosts: [],
          metadata: {
            created_by_kind: "owner_api_key",
            use_binding: vaultUseBinding("API key", "https://api.github.com"),
          },
        },
      ],
    },
  })

  const opencodeOrigin = providerLoginVaultOrigin("opencode", "opencode_go_api_key")
  assert.equal(opencodeOrigin, "https://opencode.ai")
  assert.deepEqual(
    providerLoginVaultEntries(entries, opencodeOrigin).map(entry => entry.id),
    ["cred-opencode"],
    "OpenCode sign-in must match owner Vault entries returned by vaultEntries()",
  )
  assert.deepEqual(
    connectEntryOffers(entries, { credential: "github", origin: "https://api.github.com", host: "api.github.com", allow: "read" }).map(entry => entry.id),
    ["cred-github"],
    "App connect must match owner Vault entries returned by vaultEntries() by full origin",
  )
})
test("ambiguous owner uses are refused before sending a value", () => {
  for (const value of ["", "http://example.com", "https://u:p@example.com", "https://example.com/path", "https://example.com#fragment", "https://example.com?query", "ftp://example.com"]) assert.throws(() => vaultUseBinding("Password", value))
  for (const value of ["relative", "/", "/work//key", "/work/key/", "/work/../key", "/work/./key"]) assert.throws(() => vaultUseBinding("File secret", value))
})
test("a Command secret names its variable and its service site separately, each with its own error", () => {
  const both = vaultUseErrors("Command secret", "https://api.cloudflare.com/path", "BAD=NAME")
  assert.deepEqual(both.map(error => error.field), ["variable", "usage"])
  assert.ok(both.every(error => error instanceof VaultUseError))
  assert.match(both[0]!.message, /variable name such as CLOUDFLARE_API_TOKEN/)
  assert.match(both[1]!.message, /exact site origin/)
  assert.deepEqual(vaultUseErrors("Command secret", "", "CLOUDFLARE_API_TOKEN").map(error => error.field), ["usage"])
  assert.match(vaultUseErrors("Command secret", "", "")[0]!.message, /service site/)
  assert.deepEqual(vaultUseErrors("Command secret", "https://api.cloudflare.com", ""), [])
  assert.deepEqual(vaultUseErrors("Command secret", "https://api.cloudflare.com", "CLOUDFLARE_API_TOKEN"), [])
  assert.deepEqual(vaultUseErrors("Payment card", "", ""), [])
})
test("an entry's binding gives back the fields that edit it", () => {
  assert.deepEqual(vaultUseFields(vaultUseBinding("Command secret", "https://api.cloudflare.com", "CLOUDFLARE_API_TOKEN")), { usage: "https://api.cloudflare.com", variable: "CLOUDFLARE_API_TOKEN" })
  assert.deepEqual(vaultUseFields(vaultUseBinding("Command secret", "https://api.cloudflare.com")), { usage: "https://api.cloudflare.com", variable: "" })
  assert.deepEqual(vaultUseFields(vaultUseBinding("API key", "https://api.github.com")), { usage: "https://api.github.com", variable: "" })
  assert.equal(vaultUseFields(null), null)
})
test("a Password whose value or site looks like an API key suggests the API key Kind", () => {
  assert.equal(looksLikeApiKey("re_owner_only_dummy_key_0123456789"), true)
  assert.equal(looksLikeApiKey("ghp_0123456789abcdefghijABCDEFGHIJ"), true)
  assert.equal(looksLikeApiKey("correct horse"), false)
  assert.equal(isApiSite("https://api.resend.com"), true)
  assert.equal(isApiSite("github.com"), false)
  assert.equal(suggestsApiKey("Password", "https://api.resend.com", false), true)
  assert.equal(suggestsApiKey("Password", "github.com", true), true)
  assert.equal(suggestsApiKey("API key", "https://api.resend.com", true), false)
  assert.equal(suggestsApiKey("Password", "github.com", false), false)
})

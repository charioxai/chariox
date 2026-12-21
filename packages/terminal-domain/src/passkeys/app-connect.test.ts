// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"

import type { VaultEntry } from "../vault/entries.js"
import { connectAllowText, connectEntryOffers, connectFailureText, connectGrantRequest, createdEntryId, newConnectEntryRequest, readAppConnectNeeds } from "./app-connect.js"

const listing = (accounts: unknown[], credentials: unknown[], installation_id = "app_1") => ({ AppAccounts: { installation_id, accounts, credentials } })
const github = { credential: "github", origin: "https://api.github.com", routes: 3, safety: "write" }
const entry = (over: Partial<VaultEntry>): VaultEntry => ({ id: "e1", name: "GitHub token", kind: "API key", hosts: ["api.github.com"], uses: [], ownerCreated: true, usage: "https://api.github.com", commandVariable: null, editableUse: null, paymentCard: null, vaultKey: "k", creator: null, provider: null, roomId: null, createdAt: null, updatedAt: null, ...over })

test("1375-NEEDS the kernel's account list says which credentials still have no account, and nothing when it is not this installation's list", () => {
  assert.deepEqual(readAppConnectNeeds(listing([], [github]), "app_1"), [{ credential: "github", origin: "https://api.github.com", host: "api.github.com", allow: "write" }])
  assert.deepEqual(readAppConnectNeeds(listing([{ account: "github", credential: "github", vault_credential_id: "e1", allow: "read" }], [github]), "app_1"), [], "a bound credential needs nothing")
  assert.deepEqual(readAppConnectNeeds(listing([], []), "app_1"), [], "an App with no credential needs nothing")
  assert.equal(readAppConnectNeeds(listing([], [github], "app_2"), "app_1"), null)
  assert.equal(readAppConnectNeeds({ AppRequestFailed: { code: "busy" } }, "app_1"), null)
  assert.equal(readAppConnectNeeds(listing([], [{ ...github, safety: "odd" }]), "app_1")![0]!.allow, "read", "an unknown class is the least")
})

test("1375-OFFERS only Vault entries made for HTTP use at the service are offered, by name", () => {
  const need = readAppConnectNeeds(listing([], [github]), "app_1")![0]!
  const offered = connectEntryOffers([
    entry({ uses: ["http"] }),
    entry({ id: "e2", name: "Cloudflare", hosts: ["api.cloudflare.com"], uses: ["http"], usage: "https://api.cloudflare.com" }),
    entry({ id: "e3", name: "Unrestricted token", hosts: [], uses: [], usage: "https://api.github.com" }),
    entry({ id: "e4", name: "Browser password", kind: "Password", hosts: ["api.github.com"], uses: ["browser"], usage: "https://api.github.com" }),
  ], need)
  assert.deepEqual(offered.map(offer => offer.id), ["e1", "e3"])
})

test("1375-REQUESTS a pasted token becomes an API key entry usable at the service's origin, and the grant names the entry by its id", () => {
  const need = readAppConnectNeeds(listing([], [github]), "app_1")![0]!
  assert.deepEqual(newConnectEntryRequest(need, "GitHub token", "ghp_x"), { OwnerVault: { action: "create", name: "GitHub token", kind: "API key", value: "ghp_x", use_binding: { target: { kind: "site", origin: "https://api.github.com" }, value_kind: "secret" } } })
  assert.equal(createdEntryId({ OwnerVault: { result: { action: "saved", id: "e9" } } }), "e9")
  assert.equal(createdEntryId({ OwnerVault: { result: { action: "create", id: "e9" } } }), null, "only action: saved confirms creation")
  assert.equal(createdEntryId({ AppRequestFailed: { code: "x" } }), null)
  assert.deepEqual(connectGrantRequest("app_1", need, "e9"), { GrantAppAccount: { installation_id: "app_1", account: "github", credential: "github", vault_credential_id: "e9", allow: "write" } })
})

test("1375-WORDS the card says in plain words what the App may do and why a connect failed", () => {
  const read = { credential: "github", origin: "https://api.github.com", host: "api.github.com", allow: "read" } as const
  assert.equal(connectAllowText(read), "It will only be able to read from api.github.com.")
  assert.equal(connectAllowText({ ...read, allow: "write" }), "It will be able to read from api.github.com and make changes there.")
  assert.equal(connectFailureText("api.github.com", Object.assign(new Error("locked"), { code: "vault_locked" })), "Unlock the Vault and try again.")
  assert.equal(connectFailureText("api.github.com", Object.assign(new Error("owner only"), { code: "vault_owner_only" })), "Only the owner of this machine can connect an account.")
  assert.equal(connectFailureText("api.github.com", new Error("The machine is not connected.")), "The machine is not connected. Reconnect it and try again.")
  assert.equal(connectFailureText("api.github.com", { AppRequestFailed: { code: "invalid_request" } }), "That Vault entry cannot be used for api.github.com. Pick an API key for api.github.com, or paste a new token.")
  assert.equal(connectFailureText("api.github.com", { AppRequestFailed: { code: "busy" } }), "The machine is busy. Try again in a moment.")
  assert.equal(connectFailureText("api.github.com"), "Could not connect api.github.com on this machine. Check that the Vault is unlocked and try again.")
})

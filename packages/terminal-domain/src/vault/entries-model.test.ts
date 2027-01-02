// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { VaultEntriesModel } from "./entries-model.js"
import { filterVaultEntries, vaultEntries } from "./entries.js"

const sentinel = "private-literal-do-not-store"
const credential = (id: string) => ({ id, description: `Entry ${id}`, source: { type: "vault", key: `key-${id}` }, allowed_hosts: ["example.org"], allowed_uses: ["browser"], injection: { kind: "browser", value: sentinel }, metadata: { created_by_kind: "vault_generate", created_by_id: "Ada", session_id: "room", created_at_ms: 123 } })
const listed = (...ids: string[]) => ({ CredentialsListed: { credentials: ids.map(credential) } })
const reply = (action: string, data: Record<string, unknown> = {}) => ({ OwnerVault: { result: { action, ...data } } })
const owner = { id: "owner-one", name: "Owner password", kind: "Password", usage: "example.org", created_by: "user", created_at_ms: 100, updated_at_ms: 100, value: sentinel }

const ownerCredential = { ...credential(owner.id), description: owner.name, metadata: { ...credential(owner.id).metadata, created_by_kind: "owner_password", use_binding: { target: { kind: "site", origin: "https://example.org" }, value_kind: "secret" } } }
const withOwner = () => ({ CredentialsListed: { credentials: [ownerCredential] } })

test("one inventory boundary discards unexpected secret values", () => {
  const entries = [...vaultEntries(listed("one")), ...vaultEntries(withOwner())]
  assert.equal(entries[1]?.creator, "You")
  assert.ok(!JSON.stringify(entries).includes(sentinel))
  assert.equal(filterVaultEntries(entries, "ada", "browser").length, 1)
  assert.equal(filterVaultEntries(entries, "example.org", "").length, 2)
  assert.throws(() => vaultEntries({ CredentialsListed: { credentials: [{ id: "broken" }] } }))
  assert.throws(() => vaultEntries(listed("one", "one")))
  assert.throws(() => vaultEntries({ CredentialsListed: { credentials: [ownerCredential, ownerCredential] } }))
})

test("Row 3274: an entry the machine cannot read is named beside the others and offered nowhere", () => {
  const unreadable = [{ id: "owner-3", name: "Mail password", message: "One sentence." }]
  const entries = vaultEntries({ CredentialsListed: { credentials: [credential("one"), credential("two")], unreadable } })
  assert.deepEqual(entries.map(entry => [entry.name, entry.unreadable]), [["Entry one", undefined], ["Entry two", undefined], ["Mail password", "One sentence."]])
  assert.deepEqual(filterVaultEntries(entries, "mail", "").map(entry => entry.id), ["owner-3"])
  assert.deepEqual([entries[2]!.ownerCreated, entries[2]!.vaultKey, entries[2]!.usage, entries[2]!.hosts, entries[2]!.commandVariable], [false, null, null, [], null])
  assert.deepEqual(vaultEntries(listed("one")).map(entry => entry.id), ["one"], "a machine that leaves the field out")
  assert.throws(() => vaultEntries({ CredentialsListed: { credentials: [], unreadable: [{ id: "x" }] } }))
})

test("Row 3274: an entry the machine cannot read is replaced under its own id", async () => {
  const requests: unknown[] = []
  let answer: () => Record<string, unknown> = () => reply("saved", { id: "owner-3" })
  const model = new VaultEntriesModel({ send: async request => { requests.push(request); return answer() } })
  const secret = { name: "Mail password", kind: "Password", usage: "https://example.org", variable: "" }
  assert.deepEqual(await model.replaceUnreadable("owner-3", { ...secret, generate: false, value: "new" }), { ok: true })
  assert.deepEqual(await model.replaceUnreadable("owner-3", { ...secret, generate: true }), { ok: true })
  const use_binding = { target: { kind: "site", origin: "https://example.org" }, value_kind: "secret" }
  const request = { action: "replace_unreadable", id: "owner-3", name: "Mail password", kind: "Password", use_binding }
  assert.deepEqual(requests, [{ OwnerVault: { ...request, value: "new" } }, { OwnerVault: request }])
  const sentence = "This entry is an account's sign-in. Sign in to the account again to replace it."
  answer = () => { throw Error(`owner vault: ${sentence}`) }
  assert.deepEqual(await model.replaceUnreadable("owner-3", { ...secret, generate: true }), { ok: false, message: sentence })
})

test("reordered reports preserve rows and failed background reads retain the last inventory", async () => {
  let response = listed("one", "two", owner.id), fail = false
  const model = new VaultEntriesModel({ send: async request => {
    if (fail) throw Error("kernel request timed out")
    return "ListCredentials" in (request as object) ? response : reply("list", { entries: [owner] })
  } })
  await model.refresh()
  response = listed("three", "two", "one", owner.id)
  await model.refresh()
  assert.deepEqual(model.state.get().entries.map(entry => entry.id), ["one", "two", "owner-one", "three"])
  const before = model.state.get(); fail = true
  await assert.rejects(model.refresh()); assert.ok(model.state.get() === before)
})

test("owner creation, generation, replacement and deletion use one owner API and reject unconfirmed results", async () => {
  const requests: unknown[] = []
  let confirmed = true
  const model = new VaultEntriesModel({ send: async request => {
    requests.push(request)
    const op = (request as { OwnerVault: { action: string; id?: string } }).OwnerVault
    if (!confirmed) return {}
    return reply(op.action === "delete" ? "deleted" : "saved", { id: op.id ?? owner.id })
  } })
  assert.deepEqual(await model.create({ name: owner.name, kind: owner.kind, usage: owner.usage, generate: false, value: sentinel }), { ok: true, id: owner.id })
  await model.create({ name: owner.name, kind: owner.kind, usage: owner.usage, generate: true })
  await model.replace(owner.id, "  spaces preserved  ")
  assert.deepEqual(requests[0], { OwnerVault: { action: "create", name: owner.name, kind: owner.kind, use_binding: { target: { kind: "site", origin: "https://example.org" }, value_kind: "secret" }, value: sentinel } })
  assert.deepEqual(requests[2], { OwnerVault: { action: "replace", id: owner.id, value: "  spaces preserved  " } })
  assert.deepEqual(await model.delete(owner.id), { ok: true })
  assert.ok(!JSON.stringify(model.state.get()).includes(sentinel))
  confirmed = false
  assert.equal((await model.replace(owner.id, sentinel)).ok, false)
  assert.equal((await model.delete(owner.id)).ok, false)
  assert.equal(model.state.get().busy, null)
})

test("a reveal never enters shared state and Activity admits only value-free events", async () => {
  const model = new VaultEntriesModel({ send: async request => {
    const op = (request as { OwnerVault: { action: string; id: string } }).OwnerVault
    return op.action === "reveal" ? reply("revealed", { id: op.id, value: sentinel }) : reply("activity", { id: op.id, events: [{ at_ms: 123, event: "Viewed by owner", value: sentinel }] })
  } })
  const before = model.state.get()
  const revealed = await model.reveal(owner.id)
  assert.ok(revealed.ok && revealed.value === sentinel)
  assert.equal("username" in revealed, false, "password-only reveal omits username")

  const loginModel = new VaultEntriesModel({
    send: async () => reply("revealed", { id: owner.id, value: sentinel, username: "octocat@example.com" }),
  })
  const revealedLogin = await loginModel.reveal(owner.id)
  assert.ok(revealedLogin.ok)
  assert.equal(revealedLogin.value, sentinel)
  assert.equal(revealedLogin.username, "octocat@example.com")
  assert.equal(JSON.stringify(loginModel.state.get()).includes("octocat@example.com"), false, "revealed username never enters shared state")
  assert.ok(model.state.get() === before)
  const activity = await model.activity(owner.id)
  assert.deepEqual(activity, [{ at: 123, event: "Viewed by owner" }])
  assert.ok(!JSON.stringify(activity).includes(sentinel))
})

test("an in-flight inventory cannot resurrect an entry deleted by its owner", async () => {
  let resolve: (response: Record<string, unknown>) => void = () => {}, reads = 0
  const model = new VaultEntriesModel({ send: async request => {
    if ("ListCredentials" in (request as object)) { if (++reads === 1) return listed("one"); return new Promise(done => { resolve = done }) }
    const op = (request as { OwnerVault: { action: string } }).OwnerVault
    return op.action === "list" ? reply("list", { entries: [] }) : reply("deleted", { id: "one" })
  } })
  await model.refresh()
  const reading = model.refresh()
  await model.delete("one")
  resolve(listed("one")); await reading
  assert.equal(model.state.get().entries.length, 0)
})

test("a successful change starts a fresh read without waiting for an obsolete one", async () => {
  let resolveOld: (response: Record<string, unknown>) => void = () => {}, reads = 0
  const model = new VaultEntriesModel({ send: async request => {
    if ("ListCredentials" in (request as object)) {
      if (++reads === 1) return new Promise(resolve => { resolveOld = resolve })
      return withOwner()
    }
    return reply("saved", { id: owner.id })
  } })
  const obsolete = model.refresh()
  await model.create({ name: owner.name, kind: owner.kind, usage: owner.usage, generate: true })
  const fresh = model.refresh()
  assert.equal(reads, 2)
  await fresh
  assert.deepEqual(model.state.get().entries.map(entry => entry.id), [owner.id])
  resolveOld(listed()); await obsolete
  assert.deepEqual(model.state.get().entries.map(entry => entry.id), [owner.id])
})


test("a fresh inventory follows creation order across reloads", async () => {
  const response = { CredentialsListed: { credentials: [
    { ...credential("earlier-id"), metadata: { ...credential("earlier-id").metadata, created_at_ms: 200 } },
    { ...credential("later-id"), metadata: { ...credential("later-id").metadata, created_at_ms: 100 } },
  ] } }
  for (let reload = 0; reload < 2; reload++) {
    const model = new VaultEntriesModel({ send: async () => response })
    await model.refresh()
    assert.deepEqual(model.state.get().entries.map(entry => entry.id), ["later-id", "earlier-id"])
    model.close()
  }
})

test("MP-08 a refused 2FA key says what to enter instead of asking the owner to retry", async () => {
  const refusal = "OwnerVault: local transport `credential_totp` failed: invalid TOTP key; use a base32 manual key or an otpauth://totp URI"
  const model = new VaultEntriesModel({ send: async () => { throw Error(refusal) } })
  const outcome = await model.create({ name: "GitHub 2FA", kind: "2FA code", usage: "github.com", generate: false, value: "0189" })
  assert.deepEqual(outcome, { ok: false, message: "Enter the 2FA setup key or an otpauth:// link." })
  assert.equal((await model.replace("owner-one", "0189")).ok, false)
})

test("a reveal that did not complete names why, so the window can offer the matching action", async () => {
  const answer = (failure: () => never) => new VaultEntriesModel({ send: async () => failure() })
  const locked = await answer(() => { throw Object.assign(Error("The Vault is locked. Unlock it, then try again."), { code: "vault_locked" }) }).reveal(owner.id)
  assert.equal(locked.ok, false); assert.equal(!locked.ok && locked.reason, "locked")
  for (const error of [Error("The machine is not connected."), Object.assign(Error("target daemon disconnected from relay"), { code: "target_not_connected" }), Object.assign(Error("no answer in time; the machine may have run the request"), { code: "outcome_unknown" })]) {
    const result = await answer(() => { throw error }).reveal(owner.id)
    assert.equal(result.ok, false); assert.equal(!result.ok && result.reason, "unconfirmed"); assert.equal(!result.ok && result.error, error, "the real failure is kept for the log")
  }
  const refused = await answer(() => { throw Object.assign(Error("owner only"), { code: "vault_owner_only" }) }).reveal(owner.id)
  assert.equal(!refused.ok && refused.reason, "refused")
  assert.match(!refused.ok && refused.reason === "refused" ? refused.message : "", /Only the owner of this machine/)
  const noReply = await new VaultEntriesModel({ send: async () => ({}) }).reveal(owner.id)
  assert.equal(!noReply.ok && noReply.reason, "unconfirmed")
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { ProviderAccountsModel } from "./model.js"
import type { ProviderAccountPort, ProviderAccountProfile } from "./types.js"
import type { KernelId } from "../platform/kernel-link.js"

const profile = (id: string, provider = "codex", isDefault = false): ProviderAccountProfile => ({ owner_user_id: "person", provider, profile_id: id, label: id, origin: "chariox_created", auth_state: "authenticated", is_default: isDefault })
function harness() {
  let kernel = "k1", profiles = [profile("one", "codex", true), profile("two"), profile("claude", "claude", true)]
  const requests: Record<string, unknown>[] = []
  const port: ProviderAccountPort = {
    kernelRef: "k1", currentKernelRef: () => kernel, protocolVersion: 567,
    send: async request => {
      const r = request as Record<string, Record<string, string>>; requests.push(r)
      if ("ListProviderAccountProfiles" in r) return { ProviderAccountProfilesListed: { profiles } }
      if ("CreateProviderAccountProfile" in r) { const p = { ...profile("created", r.CreateProviderAccountProfile!.provider), label: r.CreateProviderAccountProfile!.label! }; profiles = [...profiles, p]; return { ProviderAccountProfile: { profile: p } } }
      if ("StartProviderLogin" in r) return { ProviderLoginStarted: { login: { provider: r.StartProviderLogin!.provider, account_profile: r.StartProviderLogin!.account_profile, login_id: "login-1", login_kind: "chatgptDeviceCode" } } }
      if ("SetDefaultProviderAccountProfile" in r) {
        const target = r.SetDefaultProviderAccountProfile!
        profiles = profiles.map(p => p.provider === target.provider ? { ...p, is_default: p.profile_id === target.account_profile } : p)
        return { ProviderAccountProfile: { profile: profiles.find(p => p.profile_id === target.account_profile) } }
      }
      if ("RenameProviderAccountProfile" in r) {
        const target = r.RenameProviderAccountProfile!
        profiles = profiles.map(p => p.provider === target.provider && p.profile_id === target.account_profile ? { ...p, label: target.label! } : p)
        return { ProviderAccountProfile: { profile: profiles.find(p => p.profile_id === target.account_profile) } }
      }
      if ("RemoveProviderAccountProfile" in r) { const target = profiles.find(p => p.profile_id === r.RemoveProviderAccountProfile!.account_profile)!; profiles = profiles.filter(p => p !== target); return { ProviderAccountProfileRemoved: { profile: target } } }
      throw Error("Unexpected request")
    },
  }
  const model = new ProviderAccountsModel("k1" as KernelId, port)
  return { model, port, requests, switchKernel: () => { kernel = "k2" } }
}

test("MP-08 / MP-11 accounts list groups real profiles and chooses an account per provider", async () => {
  const h = harness(); await h.model.refresh()
  assert.deepEqual(h.model.state.get().providers.map(p => [p.provider, p.accounts.map(a => a.identity.profile_id)]), [["claude", ["claude"]], ["codex", ["one", "two"]]])
  await h.model.choose(profile("two"))
  assert.deepEqual(h.requests.at(-2), { SetDefaultProviderAccountProfile: { provider: "codex", account_profile: "two" } })
  assert.equal(h.model.state.get().providers.find(p => p.provider === "codex")?.accounts[0]?.identity.profile_id, "two")
  assert.equal(h.model.state.get().providers.find(p => p.provider === "claude")?.accounts[0]?.chosen, true)
})

test("MP-08 / MP-11 add starts sign-in for the created account; sign-in reuses an existing account", async () => {
  const h = harness(); await h.model.refresh()
  const added = await h.model.add({ provider: "codex", label: "Work", method: "device_code" })
  assert.equal(added.account_profile, "created")
  assert.deepEqual(h.requests.slice(1, 3), [{ CreateProviderAccountProfile: { provider: "codex", label: "Work" } }, { StartProviderLogin: { provider: "codex", account_profile: "created", method: "device_code" } }])
  await h.model.signIn(profile("two"), "device_code")
  assert.equal(h.requests.filter(r => "CreateProviderAccountProfile" in r).length, 1)
  assert.deepEqual(h.requests.at(-1), { StartProviderLogin: { provider: "codex", account_profile: "two", method: "device_code" } })
})

test("MP-08 / MP-11 remove unregisters the chosen profile without deleting its data", async () => {
  const h = harness(); await h.model.refresh(); await h.model.remove(profile("two"))
  assert.deepEqual(h.requests.at(-2), { RemoveProviderAccountProfile: { provider: "codex", account_profile: "two" } })
  assert.equal(h.requests.some(r => "DeleteProviderAccountProfileData" in r || "LogoutProvider" in r), false)
  assert.equal(h.model.state.get().providers.some(p => p.accounts.some(a => a.identity.profile_id === "two")), false)
})

test("MP-08 / MP-11 an older list reply cannot restore an account removed by a newer read", async () => {
  const h = harness(); await h.model.refresh()
  let resolve!: (value: Record<string, unknown>) => void
  h.port.send = () => new Promise(done => { resolve = done })
  const old = h.model.refresh()
  h.port.send = async () => ({ ProviderAccountProfilesListed: { profiles: [profile("latest")] } })
  await h.model.refresh(); resolve({ ProviderAccountProfilesListed: { profiles: [profile("stale")] } }); await old
  assert.equal(h.model.state.get().providers[0]?.accounts[0]?.identity.profile_id, "latest")
})

test("MP-08 / MP-11 errors keep the last account list and explain failure", async () => {
  const h = harness(); await h.model.refresh()
  h.port.send = async () => { throw Error("account is in use") }
  await assert.rejects(h.model.remove(profile("two")), /Could not update the account/)
  assert.match(h.model.state.get().error ?? "", /Could not update the account/)
  assert.equal(h.model.state.get().providers.flatMap(p => p.accounts).length, 3)
  assert.equal(h.model.state.get().pending, null)
})

test("MP-08 / MP-11 a machine switch never sends an account to another machine", async () => {
  const h = harness(); await h.model.refresh(); const before = h.requests.length; h.switchKernel()
  await assert.rejects(h.model.choose(profile("two")), /machine changed/i)
  assert.equal(h.requests.length, before)
})

test("MP-08 / MP-11 failed login leaves the created account available to sign in again", async () => {
  const h = harness(), send = h.port.send
  h.port.send = request => "StartProviderLogin" in (request as Record<string, unknown>) ? Promise.reject(Error("provider login unavailable")) : send(request)
  await assert.rejects(h.model.add({ provider: "codex", label: "Work", method: "device_code" }), /Could not add the account/)
  assert.equal(h.model.state.get().providers.flatMap(p => p.accounts).some(a => a.identity.profile_id === "created"), true)
  assert.match(h.model.state.get().error ?? "", /Could not add the account/)
})

test("MP-08 / MP-11 sign-in settles loading when it supersedes an account read", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  let resolve!: (value: Record<string, unknown>) => void
  h.port.send = request => "ListProviderAccountProfiles" in (request as Record<string, unknown>) ? new Promise(done => { resolve = done }) : send(request)
  const stale = h.model.refresh()
  await h.model.signIn(profile("two"), "device_code")
  resolve({ ProviderAccountProfilesListed: { profiles: [] } }); await stale
  assert.equal(h.model.state.get().phase, "ready")
  assert.equal(h.model.state.get().providers.flatMap(p => p.accounts).length, 3)
})

test("MP-08 / MP-11 a successful removal with a failed list read explains what completed", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  h.port.send = request => "ListProviderAccountProfiles" in (request as Record<string, unknown>) ? Promise.reject(Error("machine unavailable")) : send(request)
  await assert.rejects(h.model.remove(profile("two")), /Account removed.*Reopen Accounts/)
  assert.equal(h.model.state.get().phase, "failed")
})

test("MP-08 / MP-11 sign-in status, input and cancellation use the machine's login id", async () => {
  const h = harness(), send = h.port.send
  const login = { provider: "codex", account_profile: "two", login_id: "login-1", state: "running", terminal_output_base64: "", started_at_ms: 1, updated_at_ms: 2 }
  h.port.send = async request => {
    const r = request as Record<string, unknown>
    if ("GetProviderLoginStatus" in r) { h.requests.push(r); return { ProviderLoginStatus: { login } } }
    if ("SendProviderLoginInput" in r) { h.requests.push(r); return { ProviderLoginInputSent: { login_id: "login-1", byte_count: 0 } } }
    if ("CancelProviderLogin" in r) { h.requests.push(r); return { ProviderLoginCancelled: { login: { ...login, state: "cancelled" } } } }
    return send(request)
  }
  assert.equal((await h.model.loginStatus("login-1")).state, "running")
  await h.model.loginInput("login-1", "")
  assert.equal((await h.model.cancelLogin("login-1")).state, "cancelled")
  assert.deepEqual(h.requests.slice(0, 3), [{ GetProviderLoginStatus: { login_id: "login-1" } }, { SendProviderLoginInput: { login_id: "login-1", data_base64: "" } }, { CancelProviderLogin: { login_id: "login-1" } }])
  assert.equal(h.model.state.get().phase, "ready")
})

test("MP-08 / MP-11 finished sign-in refreshes auth state from the machine", async () => {
  const h = harness(), send = h.port.send
  h.port.send = request => "GetProviderLoginStatus" in (request as Record<string, unknown>) ? Promise.resolve({ ProviderLoginStatus: { login: { provider: "codex", account_profile: "two", login_id: "login-1", state: "succeeded", terminal_output_base64: "", started_at_ms: 1, updated_at_ms: 2 } } }) : send(request)
  assert.equal((await h.model.loginStatus("login-1")).state, "succeeded")
  assert.equal(h.model.state.get().providers.flatMap(p => p.accounts).length, 3)
})

test("MP-08 / MP-11 closing discards a pending account list", async () => {
  const h = harness(); await h.model.refresh()
  let resolve!: (value: Record<string, unknown>) => void
  h.port.send = () => new Promise(done => { resolve = done })
  const pending = h.model.refresh(); h.model.close()
  const closed = h.model.state.get()
  resolve({ ProviderAccountProfilesListed: { profiles: [] } })
  await assert.rejects(pending, /Reopen Accounts/)
  assert.equal(h.model.state.get(), closed)
})

test("MP-08 / MP-11 a started login survives a failed account list refresh and the refresh error is reported", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  h.port.send = request => "ListProviderAccountProfiles" in (request as Record<string, unknown>) ? Promise.reject(Error("machine unavailable")) : send(request)
  const login = await h.model.add({ provider: "codex", label: "Work", method: "device_code" })
  assert.equal(login.login_id, "login-1")
  assert.equal(h.requests.filter(r => "CreateProviderAccountProfile" in r).length, 1)
  assert.match(h.model.state.get().error ?? "", /Could not read the accounts/)
  assert.equal(h.model.state.get().phase, "failed")
  assert.equal(h.model.state.get().pending, null)
  assert.equal(h.model.state.get().providers.flatMap(p => p.accounts).length, 3)
})

const idsOf = (h: ReturnType<typeof harness>, provider: string) => h.model.state.get().providers.find(group => group.provider === provider)!.accounts
test("WT-12 the chosen account shows before the machine answers and the refusal puts the previous list back", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  let refuse!: (error: Error) => void
  h.port.send = request => "SetDefaultProviderAccountProfile" in (request as Record<string, unknown>) ? new Promise((_, reject) => { refuse = reject }) : send(request)
  const choosing = h.model.choose(profile("two"))
  assert.deepEqual(idsOf(h, "codex").map(a => [a.identity.profile_id, a.chosen]), [["two", true], ["one", false]], "chosen and first at once")
  refuse(Error("account is busy"))
  await assert.rejects(choosing, /Could not update the account/)
  assert.deepEqual(idsOf(h, "codex").map(a => [a.identity.profile_id, a.chosen]), [["one", true], ["two", false]])
  assert.match(h.model.state.get().error ?? "", /Could not update the account/)
  assert.equal(h.model.state.get().pending, null)
})

test("WT-12 a new name shows at once, reaches the machine as a rename, and a refusal restores the old name", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  let refuse!: (error: Error) => void
  h.port.send = request => "RenameProviderAccountProfile" in (request as Record<string, unknown>) ? new Promise((_, reject) => { refuse = reject }) : send(request)
  const renaming = h.model.rename(profile("two"), "  Work  ")
  assert.equal(idsOf(h, "codex").find(a => a.identity.profile_id === "two")?.identity.label, "Work")
  refuse(Error("name taken"))
  await assert.rejects(renaming, /Could not update the account/)
  assert.equal(idsOf(h, "codex").find(a => a.identity.profile_id === "two")?.identity.label, "two")
  h.port.send = send
  await h.model.rename(profile("two"), " Work ")
  assert.deepEqual(h.requests.find(r => "RenameProviderAccountProfile" in r), { RenameProviderAccountProfile: { provider: "codex", account_profile: "two", label: "Work" } })
  assert.equal(idsOf(h, "codex").find(a => a.identity.profile_id === "two")?.identity.label, "Work")
  await assert.rejects(h.model.rename(profile("two"), "   "), /Name the account/)
})

test("WT-12 another change can start while the list is read again after the first", async () => {
  const h = harness(); await h.model.refresh(); const send = h.port.send
  const lists: ((value: Record<string, unknown>) => void)[] = []
  h.port.send = request => "ListProviderAccountProfiles" in (request as Record<string, unknown>) ? new Promise(done => { lists.push(done) }) : send(request)
  const first = h.model.choose(profile("two"))
  await new Promise(done => setImmediate(done))
  assert.equal(h.model.state.get().pending, null, "only the machine request holds the action")
  const second = h.model.rename(profile("one"), "Home")
  await new Promise(done => setImmediate(done))
  assert.equal(lists.length, 2)
  const latest = { ProviderAccountProfilesListed: { profiles: [{ ...profile("one"), label: "Home" }, profile("two", "codex", true)] } }
  lists[1]!(latest); lists[0]!({ ProviderAccountProfilesListed: { profiles: [profile("one", "codex", true), profile("two")] } })
  await Promise.all([first, second])
  assert.deepEqual(idsOf(h, "codex").map(a => [a.identity.label, a.chosen]), [["two", true], ["Home", false]], "the older list does not undo the newer change")
})

test("WT-12 a machine that reported no protocol is asked instead of refused", async () => {
  const h = harness(); (h.port as { protocolVersion?: number }).protocolVersion = undefined
  await h.model.refresh()
  assert.equal(h.model.state.get().phase, "ready")
  ;(h.port as { protocolVersion?: number }).protocolVersion = 100
  await assert.rejects(h.model.refresh(), /Update the machine/)
})


test("MP-08 / MP-09 / MP-10 / MP-11 account creation classifies refusals without transport details", async () => {
  for (const [code, expected] of [
    ["provider_account_name_taken", "An account named Work already exists. Choose another name."],
    ["local_transport_error", "Could not add the account. Try again."],
    ["unknown_future_code", "Could not add the account. Try again."],
  ]) {
    const h = harness()
    const send = h.port.send
    h.port.send = async request => {
      if ("CreateProviderAccountProfile" in (request as Record<string, unknown>)) throw Object.assign(Error("local transport `create` failed: private-path (code=" + code + ")"), { code })
      return send(request)
    }
    await assert.rejects(h.model.add({ provider: "claude", label: "Work", method: "terminal" }), { message: expected })
    assert.equal(h.model.state.get().error, expected)
  }
})


test("MP-08 / MP-09 / MP-10 / MP-11 sign-in input classifies every account refusal and unknown errors safely", async () => {
  const cases = [
    ["provider_login_code_invalid", "The code could not be read. Copy the whole code and try again."],
    ["provider_profile_unavailable", "This account is no longer available. Choose another account."],
    ["provider_profile_unverified", "Check this account's sign-in and try again."],
    ["provider_profile_unauthenticated", "Sign in to this account and try again."],
    ["provider_profile_usage_exhausted", "This account has reached its limit. Choose another account."],
    ["credential_vault_locked", "Unlock the Vault and try again."],
    ["provider_executable_not_found", "Install the provider on this machine and try again."],
    ...["permission_denied", "unauthorized", "forbidden"].map(code => [code, "You do not have permission to manage this account."]),
    ...["target_not_connected", "target_disconnected", "unavailable"].map(code => [code, "The machine is not connected. Try again when it reconnects."]),
    ...["local_transport_error", "unknown_future_code", undefined].map(code => [code, "Could not send the code. Try again."]),
  ]
  for (const [code, expected] of cases) {
    const h = harness()
    h.port.send = async () => { throw Object.assign(Error("INTERNAL stack: localTransport failed at /private/path"), { code }) }
    await assert.rejects(h.model.loginInput("login-1", btoa("abc123#def456\r")), { message: expected })
  }
})

test("removing an account starts the Undo window from the kernel answer and undoRemove restores it", async () => {
  const h = harness()
  let profiles = [profile("one", "codex", true), profile("two", "codex", false)]
  let pendingRemovals: Record<string, unknown>[] = []
  let removedProfile: typeof profiles[number] | null = null
  const requests: Record<string, unknown>[] = []
  h.port.send = async request => {
    const r = request as Record<string, Record<string, string>>
    requests.push(r)
    if ("ListProviderAccountProfiles" in r) return { ProviderAccountProfilesListed: { profiles, pending_removals: pendingRemovals } }
    if ("RemoveProviderAccountProfile" in r) {
      const target = profiles.find(p => p.profile_id === r.RemoveProviderAccountProfile!.account_profile)!
      removedProfile = target
      profiles = profiles.filter(p => p !== target)
      const now = Date.now()
      const pending = {
        removal_id: "acct-rm-test-1",
        provider: target.provider,
        profile_id: target.profile_id,
        label: target.label,
        removed_at_ms: now,
        undo_display_ms: 5_000,
        undo_display_until_ms: now + 5_000,
        finalize_at_ms: now + 7_000,
      }
      pendingRemovals = [pending]
      return { ProviderAccountProfileRemoved: { profile: target, pending_removal: pending } }
    }
    if ("UndoRemoveProviderAccountProfile" in r) {
      assert.equal(r.UndoRemoveProviderAccountProfile!.removal_id, "acct-rm-test-1")
      pendingRemovals = []
      if (removedProfile && !profiles.some(p => p.profile_id === removedProfile!.profile_id)) {
        profiles = [...profiles, removedProfile]
      }
      return { ProviderAccountProfileRemovalUndone: { profile: removedProfile!, already_undone: false } }
    }
    throw Error(`unexpected request ${JSON.stringify(r)}`)
  }
  await h.model.refresh()
  const before = Date.now()
  const pending = await h.model.remove(profile("two"))
  assert.ok(pending)
  assert.equal(pending.removalId, "acct-rm-test-1")
  assert.equal(pending.displayMs, 5_000)
  assert.ok(pending.displayUntilMs >= before + 4_900 && pending.displayUntilMs <= Date.now() + 5_100)
  assert.equal(h.model.state.get().pendingRemovals.length, 1)
  assert.deepEqual(idsOf(h, "codex").map(a => a.identity.profile_id), ["one"])

  await h.model.undoRemove("acct-rm-test-1")
  assert.equal(h.model.state.get().pendingRemovals.length, 0)
  assert.deepEqual(idsOf(h, "codex").map(a => a.identity.profile_id), ["one", "two"])
  assert.ok(requests.some(r => "UndoRemoveProviderAccountProfile" in r))
})

test("row 2952: undoable remove resolves immediately without waiting for slow or failing ListProviderAccountProfiles", async () => {
  const h = harness()
  let listCalls = 0
  const release: { fn?: () => void } = {}
  h.port.send = async request => {
    const r = request as Record<string, Record<string, string>>
    if ("ListProviderAccountProfiles" in r) {
      listCalls += 1
      if (listCalls === 1) return { ProviderAccountProfilesListed: { profiles: [profile("one", "codex", true), profile("two", "codex", false)] } }
      await new Promise<void>(resolve => { release.fn = resolve })
      throw Error("slow refresh failed")
    }
    if ("RemoveProviderAccountProfile" in r) {
      const now = Date.now()
      return {
        ProviderAccountProfileRemoved: {
          profile: profile("two", "codex", false),
          pending_removal: {
            removal_id: "acct-rm-fast-1",
            provider: "codex",
            profile_id: "two",
            label: "two",
            removed_at_ms: now,
            undo_display_ms: 5_000,
            undo_display_until_ms: now + 5_000,
            finalize_at_ms: now + 7_000,
          },
        },
      }
    }
    throw Error(`unexpected request ${JSON.stringify(r)}`)
  }
  await h.model.refresh()
  const pending = await h.model.remove(profile("two"))
  assert.ok(pending)
  assert.equal(pending.removalId, "acct-rm-fast-1")
  assert.deepEqual(idsOf(h, "codex").map(a => a.identity.profile_id), ["one"])
  assert.equal(h.model.state.get().pendingRemovals.length, 1)
  release.fn?.()
})

test("showPendingRemovals syncs Undo rows from the kernel resource feed for a second open page", () => {
  const h = harness()
  const now = Date.now()
  h.model.showPendingRemovals([{
    removal_id: "acct-rm-feed-1",
    provider: "claude",
    profile_id: "work",
    label: "Work",
    removed_at_ms: now - 1_000,
    undo_display_ms: 5_000,
    undo_display_until_ms: now + 4_000,
    finalize_at_ms: now + 6_000,
  }])
  const entries = h.model.state.get().pendingRemovals
  assert.equal(entries.length, 1)
  assert.equal(entries[0]!.removalId, "acct-rm-feed-1")
  assert.ok(entries[0]!.displayUntilMs <= Date.now() + 5_000)

  h.model.showPendingRemovals([])
  assert.equal(h.model.state.get().pendingRemovals.length, 0)
})

test("row 2952: showPendingRemovals uses undo_remaining_ms so a skewed server clock never hides Undo", () => {
  const h = harness()
  const now = Date.now()
  // Server clock is 1 hour behind client Date.now(), so undo_display_until_ms < now,
  // while server-computed undo_remaining_ms reports 4000ms remaining.
  h.model.showPendingRemovals([{
    removal_id: "acct-rm-skew-1",
    provider: "claude",
    profile_id: "work",
    label: "Work",
    removed_at_ms: now - 3_601_000,
    undo_display_ms: 5_000,
    undo_display_until_ms: now - 3_596_000,
    undo_remaining_ms: 4_000,
    finalize_at_ms: now - 3_594_000,
  }])
  const entries = h.model.state.get().pendingRemovals
  assert.equal(entries.length, 1)
  assert.ok(entries[0]!.displayUntilMs >= now + 3_500 && entries[0]!.displayUntilMs <= Date.now() + 4_500)
})

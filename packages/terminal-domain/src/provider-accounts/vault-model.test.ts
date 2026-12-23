// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "../platform/kernel-link.js"
import { KernelVaultModel } from "./vault-model.js"
import type { ProviderAccountPort } from "./types.js"

const refusal = (code: string, message = code) => Object.assign(new Error(message), { code })

const keep = { kind: "until_kernel_stops" } as const

function harness(protocol = 984) {
  const state = { locked: true, expiresAtMs: null as number | null, unlockFailure: null as Error | null, offline: false, requests: [] as string[], sent: [] as unknown[] }
  const port: ProviderAccountPort = {
    kernelRef: "home", currentKernelRef: () => "home", protocolVersion: protocol,
    send: async request => {
      const kind = Object.keys(request as object)[0]!
      if (state.offline) throw Error("offline")
      state.requests.push(kind)
      state.sent.push(request)
      if (kind === "GetCredentialVaultStatus") return { CredentialVaultStatus: { status: { unlocked: !state.locked, ...(state.expiresAtMs === null || state.locked ? {} : { expires_at_ms: state.expiresAtMs }) }, unlock: { durations: [{ kind: "once" }, { kind: "minutes", minutes: 60 }, { kind: "until_kernel_stops" }], default: { kind: "minutes", minutes: 60 } } } }
      if (kind === "UnlockCredentialVault") { if (state.unlockFailure) throw state.unlockFailure; state.locked = false; return { CredentialVaultUnlocked: { status: { unlocked: true, ...(state.expiresAtMs === null ? {} : { expires_at_ms: state.expiresAtMs }) }, action: "unlocked" } } }
      if (kind === "LockCredentialVault") { state.locked = true; return { CredentialVaultLocked: { status: { unlocked: false } } } }
      throw Error("Unexpected request")
    },
  }
  return { model: new KernelVaultModel("home" as KernelId, port), state }
}

test("the Vault is unknown until the kernel answers, then locked or unlocked", async () => {
  const h = harness()
  assert.equal(h.model.state.get().locked, null)
  await h.model.refresh()
  assert.equal(h.model.state.get().locked, true)
  h.state.locked = false
  await h.model.refresh()
  assert.equal(h.model.state.get().locked, false)
})

test("a kernel without Vault unlock is never asked and stays unknown", async () => {
  const h = harness(983)
  await h.model.refresh()
  assert.equal(h.model.state.get().locked, null)
  assert.deepEqual(h.state.requests, [])
})

test("a wrong passphrase leaves the Vault locked and answers with the kernel's refusal", async () => {
  const h = harness(); await h.model.refresh()
  h.state.unlockFailure = refusal("vault_passphrase_wrong")
  const outcome = await h.model.unlock("nope", keep, "vault_window", "home")
  assert.ok(!outcome.ok && outcome.message === "Wrong passphrase for home. Try again.")
  assert.equal(h.model.state.get().locked, true)
  for (const [code, message, expected] of [
    ["vault_unreadable", "unreadable", "The Vault could not be unlocked. Try again."],
    ["vault_awaiting_passphrase", "vault_awaiting_passphrase", "The Vault could not be unlocked. Try again."],
    ["vault_locked", "vault_locked", "The Vault could not be unlocked. Try again."],
    ["vault_unlock_rate_limited", "Too many wrong passphrases. Try again in 30 seconds.", "Too many wrong passphrases. Try again in 30 seconds."],
  ]) {
    h.state.unlockFailure = refusal(code!, message!)
    assert.deepEqual(await h.model.unlock("nope", keep, "vault_window", "home"), { ok: false, message: expected })
    assert.equal(h.model.state.get().locked, true)
  }
})

test("the right passphrase unlocks without a session and the state follows at once", async () => {
  const h = harness(); await h.model.refresh()
  const outcome = await h.model.unlock("right", keep, "vault_window", "home")
  assert.ok(outcome.ok)
  assert.equal(h.model.state.get().locked, false)
  assert.deepEqual(h.state.requests, ["GetCredentialVaultStatus", "UnlockCredentialVault"])
})

test("the receiving Vault sends a passphrase once and never keeps it in model state", async () => {
  const h = harness()
  await h.model.unlock("never-stored-pass", keep, "vault_window", "home")
  assert.equal(JSON.stringify(h.model.state.get()).includes("never-stored-pass"), false)
  assert.equal(h.state.sent.filter(request => JSON.stringify(request).includes("never-stored-pass")).length, 1)
})

test("a status read that fails keeps what was last known", async () => {
  const h = harness(); await h.model.refresh()
  h.state.offline = true
  await assert.rejects(h.model.refresh())
  assert.equal(h.model.state.get().locked, true)
})

test("asking opens the popup only while locked; dismissal is kept in the state and is not offered again by itself", async () => {
  const h = harness(); await h.model.refresh()
  h.model.ask("window")
  assert.equal(h.model.state.get().asking, "window")
  h.model.dismiss()
  assert.equal(h.model.state.get().asking, null)
  assert.equal(h.model.state.get().offered, true)
  h.state.locked = false
  await h.model.refresh()
  h.model.ask("window")
  assert.equal(h.model.state.get().asking, null, "nothing to ask once unlocked")
})

test("a transport failure during the unlock leaves the popup open for another try", async () => {
  const h = harness(); await h.model.refresh()
  h.model.ask("window")
  h.state.unlockFailure = Error("connection lost")
  const outcome = await h.model.unlock("right", keep, "vault_window", "home")
  assert.ok(!outcome.ok && outcome.message === "The Vault could not be unlocked. Try again.")
  assert.equal(h.model.state.get().asking, "window")
  assert.equal(h.model.state.get().locked, true)
})

test("the popup belongs to the window that asked last; only that window releases it", async () => {
  const h = harness(); await h.model.refresh()
  h.model.ask("a"); h.model.ask("b")
  assert.equal(h.model.state.get().asking, "b")
  h.model.release("a")
  assert.equal(h.model.state.get().asking, "b", "a window that did not ask leaves the popup")
  h.model.release("b")
  assert.equal(h.model.state.get().asking, null)
})

test("the unlock sends the duration the person chose and the status offers the kernel's own list", async () => {
  const h = harness(); await h.model.refresh()
  assert.deepEqual(h.model.state.get().options?.default, { kind: "minutes", minutes: 60 })
  assert.equal(h.model.state.get().options?.durations.length, 3)
  await h.model.unlock("right", { kind: "once" }, "settings", "home")
  assert.deepEqual(h.state.sent.at(-1), { UnlockCredentialVault: { passphrase: "right", duration: { kind: "once" }, surface: "settings" } })
})

test("the options are read when no window has read them yet, and a kernel that sends none is refused", async () => {
  const h = harness()
  assert.deepEqual((await h.model.unlockOptions()).default, { kind: "minutes", minutes: 60 })
  const old = harness(983)
  await assert.rejects(old.model.unlockOptions())
})

test("the lease is the expiry the kernel reports: none for a Vault that stays open until the kernel stops, none while locked", async () => {
  const h = harness()
  await h.model.refresh()
  assert.equal(h.model.state.get().expiresAt, null, "locked: no lease")
  h.state.locked = false
  await h.model.refresh()
  assert.equal(h.model.state.get().expiresAt, null, "no expiry reported: until the kernel stops")
  h.state.expiresAtMs = 1_800_000_000_000
  await h.model.refresh()
  assert.equal(h.model.state.get().expiresAt, 1_800_000_000_000)
  h.state.locked = true
  await h.model.refresh()
  assert.equal(h.model.state.get().expiresAt, null)
})

test("unlocking takes the lease from the kernel's answer and locking clears it", async () => {
  const h = harness(); await h.model.refresh()
  h.state.expiresAtMs = 1_800_000_000_000
  await h.model.unlock("right", { kind: "minutes", minutes: 60 }, "vault_window", "home")
  assert.equal(h.model.state.get().expiresAt, 1_800_000_000_000)
  assert.deepEqual(await h.model.lock(), { ok: true })
  assert.equal(h.model.state.get().locked, true)
  assert.equal(h.model.state.get().expiresAt, null)
})

// Landing 8 item 3: a kernel with no Vault is created from the owner's client.
const options = { durations: [{ kind: "once" }, { kind: "until_kernel_stops" }], default: { kind: "once" } }
function emptyKernel() {
  const sent: Record<string, unknown>[] = []
  const state = { awaiting: true, created: false }
  const port: ProviderAccountPort = {
    kernelRef: "new", currentKernelRef: () => "new", protocolVersion: 1100,
    send: async request => {
      sent.push(request as Record<string, unknown>)
      const kind = Object.keys(request as object)[0]!
      if (kind === "GetCredentialVaultStatus") return { CredentialVaultStatus: { status: { unlocked: state.created, ...(state.awaiting && !state.created ? { awaiting_passphrase: true } : {}) }, unlock: options } }
      if (kind === "CreateCredentialVault") { state.created = true; return { CredentialVaultUnlocked: { status: { unlocked: true }, action: "created" } } }
      if (kind === "SealCredentialVaultKey") return { CredentialVaultKeySealed: { seed: { sealed: "opaque" } } }
      throw Error("Unexpected request")
    },
  }
  return { model: new KernelVaultModel("new" as KernelId, port), port, sent, state }
}

test("a kernel with no Vault reports it, and the owner creates it with a passphrase", async () => {
  const h = emptyKernel()
  await h.model.refresh()
  assert.equal(h.model.state.get().awaitingPassphrase, true)
  assert.equal(h.model.state.get().locked, true)
  assert.deepEqual(await h.model.create("my phrase", "Mac"), { ok: true, current: true })
  assert.deepEqual(h.sent.find(request => "CreateCredentialVault" in request), { CreateCredentialVault: { origin: { kind: "passphrase", passphrase: "my phrase" } } })
  assert.equal(h.model.state.get().awaitingPassphrase, false)
  assert.equal(h.model.state.get().locked, false)
})

test("a kernel with no Vault is created from the seed another machine's open Vault sealed for it", async () => {
  const h = emptyKernel()
  await h.model.refresh()
  assert.deepEqual(await h.model.createFromSeed({ sealed: "opaque" }, "Mac"), { ok: true, current: true })
  assert.deepEqual(h.sent.find(request => "CreateCredentialVault" in request), { CreateCredentialVault: { origin: { kind: "seed", seed: { sealed: "opaque" } } } })
  assert.equal(h.model.state.get().locked, false)
})

test("a refused creation names the machine and keeps the kernel waiting for its passphrase", async () => {
  const h = emptyKernel()
  await h.model.refresh()
  const refused = Object.assign(new Error("exists"), { code: "vault_exists" })
  ;h.port.send = async () => { throw refused }
  const outcome = await h.model.create("x", "Mac")
  assert.ok(!outcome.ok)
  assert.equal(h.model.state.get().awaitingPassphrase, true)
})

test("dp-S1 Lock while the link is not up waits, is sent once when it is, and never after a failure", async () => {
  const h = harness(); await h.model.refresh(); h.state.locked = false
  let up!: () => void, fail!: (error: Error) => void
  let verdict: Promise<void> = new Promise<void>((resolve, reject) => { up = resolve; fail = reject })
  ;(h.model as unknown as { port: { whenReady?: () => Promise<void> } }).port.whenReady = async () => verdict
  const sentBefore = h.state.sent.length
  const waiting = h.model.lock()
  await Promise.resolve(); await Promise.resolve()
  assert.equal(h.state.sent.length, sentBefore, "nothing is sent while the link is not up")
  up()
  assert.deepEqual(await waiting, { ok: true })
  assert.equal(h.state.requests.filter(kind => kind === "LockCredentialVault").length, 1, "sent once")
  h.state.locked = false
  verdict = new Promise<void>((_, reject) => { fail = reject })
  const refused = h.model.lock()
  fail(new Error("Could not reach Home. Try again when it is back."))
  assert.deepEqual(await refused, { ok: false, message: "Could not reach Home. Try again when it is back." })
  assert.equal(h.state.requests.filter(kind => kind === "LockCredentialVault").length, 1, "the failed lock was not sent later")
})

test("a volatile process_memory Vault (empty path) is reported as volatile and unlocked", async () => {
  const port: ProviderAccountPort = {
    kernelRef: "worker", currentKernelRef: () => "worker", protocolVersion: 1100,
    send: async () => ({ CredentialVaultStatus: { status: { path: "", unlocked: true }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } } }),
  }
  const model = new KernelVaultModel("worker" as KernelId, port)
  await model.refresh()
  assert.equal(model.state.get().volatile, true)
  assert.equal(model.state.get().locked, false)
  assert.equal(model.state.get().awaitingPassphrase, false)
})

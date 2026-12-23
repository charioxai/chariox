// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { ProviderAccountsModel } from "./model.js"
import { ProviderLoginSession } from "./login-session.js"
import type { ProviderAccountPort, ProviderLoginStart } from "./types.js"
import type { KernelId } from "../platform/kernel-link.js"

const start = (extra: Partial<ProviderLoginStart> = {}): ProviderLoginStart => ({ provider: "codex", account_profile: "two", login_kind: "chatgptDeviceCode", login_id: "login-1", verification_url: "https://example.test/device", user_code: "ABCD-1234", ...extra })
const status = (state: string, extra: Record<string, unknown> = {}) => ({ ProviderLoginStatus: { login: { provider: "codex", account_profile: "two", login_id: "login-1", state, terminal_output_base64: "", started_at_ms: 1, updated_at_ms: 2, ...extra } } })

function harness(login = start(), first: (() => Record<string, unknown>)[] = [], protocolVersion = 1012) {
  const requests: Record<string, unknown>[] = []
  const answers = [...first]
  const port: ProviderAccountPort = {
    kernelRef: "k1", currentKernelRef: () => "k1", protocolVersion,
    send: async request => {
      const r = request as Record<string, unknown>; requests.push(r)
      if ("ListProviderAccountProfiles" in r) return { ProviderAccountProfilesListed: { profiles: [] } }
      if ("CancelProviderLogin" in r) return { ProviderLoginCancelled: { login: status("cancelled").ProviderLoginStatus.login } }
      if ("SendProviderLoginInput" in r) return { ProviderLoginInputSent: { login_id: "login-1", byte_count: 1 } }
      if ("SendProviderLoginVaultEntry" in r) return { ProviderLoginVaultEntrySent: { login_id: "login-1" } }
      return (answers.shift() ?? (() => status("running")))()
    },
  }
  const model = new ProviderAccountsModel("k1" as KernelId, port)
  const timers: (() => void)[] = []
  // Browsers refuse setTimeout on any receiver but the window, so the session must call these detached.
  const session = new ProviderLoginSession(model, login, function (this: unknown, run) { assert.equal(this, undefined, "schedule is called detached"); timers.push(run); return timers.length as unknown as ReturnType<typeof setTimeout> }, function (this: unknown) { assert.equal(this, undefined, "unschedule is called detached") })
  const settle = () => new Promise(done => setImmediate(done))
  return { model, session, requests, answers, timers, settle }
}
const text = (value: string) => Buffer.from(value).toString("base64")

test("WT-12 a device-code sign-in shows the kernel's link and code and follows the login until it succeeds", async () => {
  const h = harness(); await h.settle()
  assert.deepEqual([h.session.state.get().url, h.session.state.get().userCode, h.session.state.get().phase], ["https://example.test/device", "ABCD-1234", "running"])
  assert.equal(h.timers.length, 1, "polls again while it runs")
  h.answers.push(() => status("succeeded")); h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().phase, "succeeded")
  assert.equal(h.timers.length, 0, "stops polling once it finished")
  assert.equal(h.requests.some(r => "ListProviderAccountProfiles" in r), true, "the account list is read again")
})

test("WT-12 a terminal sign-in shows the provider's instructions and its link, and accepts typed input", async () => {
  const h = harness(start({ login_kind: "terminal", verification_url: null, user_code: null }), [() => status("running", { terminal_output_base64: text("Open https://auth.example.test/x then paste the code"), interaction: { custom_choice: { id: "code", label: "Code", placeholder: "Paste the code" } } })])
  await h.settle()
  assert.equal(h.session.state.get().url, "https://auth.example.test/x")
  assert.deepEqual(h.session.state.get().input, { label: "Code", placeholder: "Paste the code" })
  await h.session.sendInput("secret-code")
  assert.deepEqual(h.requests.find(r => "SendProviderLoginInput" in r), { SendProviderLoginInput: { login_id: "login-1", data_base64: text("secret-code\r") } })
})

test("WT-12 cancelling a running sign-in asks the kernel to end it; closing a finished one does not", async () => {
  const h = harness(); await h.settle()
  await h.session.cancel()
  assert.deepEqual(h.requests.filter(r => "CancelProviderLogin" in r), [{ CancelProviderLogin: { login_id: "login-1" } }])
  h.timers.shift()!(); await h.settle()
  assert.equal(h.requests.filter(r => "GetProviderLoginStatus" in r).length, 1, "no polling after cancel")
  const done = harness(start(), [() => status("succeeded")]); await done.settle()
  await done.session.cancel()
  assert.equal(done.requests.some(r => "CancelProviderLogin" in r), false)
})

test("MP-08 / MP-09 / MP-10 / MP-11 background status failures stay silent and retry", async () => {
  const h = harness(start(), [() => { throw Error("kernel busy") }]); await h.settle()
  assert.equal(h.session.state.get().error, null)
  assert.equal(h.timers.length, 1)
  h.answers.push(() => status("succeeded")); h.timers.shift()!(); await h.settle()
  assert.deepEqual([h.session.state.get().phase, h.session.state.get().error], ["succeeded", null])
})


test("MP-08 / MP-09 / MP-10 / MP-11 input refusal stays plain and survives a running status poll", async () => {
  const h = harness(start({ provider: "claude", login_kind: "terminal" }))
  await h.settle()
  h.model.loginInput = async () => { throw Object.assign(Error("local transport internal stack"), { code: "provider_login_code_incomplete" }) }
  await assert.rejects(h.session.sendInput("abc123"))
  assert.equal(h.session.state.get().error, "The code looks incomplete. Copy the whole code, including # and the part after it.")
  h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().phase, "running")
  assert.equal(h.session.state.get().error, "The code looks incomplete. Copy the whole code, including # and the part after it.")
  assert.notEqual(h.session.state.get().input, null)
})

test("MP-08 / MP-09 / MP-10 / MP-11 a complete pasted code reaches the kernel including its state", async () => {
  const h = harness(start({ provider: "claude", login_kind: "terminal" })); await h.settle()
  await h.session.sendInput("abc123#def456")
  assert.deepEqual(h.requests.find(r => "SendProviderLoginInput" in r), { SendProviderLoginInput: { login_id: "login-1", data_base64: text("abc123#def456\r") } })
})


test("MP-08 / MP-09 / MP-10 / MP-11 copied instructions and code reach the kernel intact as UTF-8", async () => {
  const h = harness(start({ provider: "claude", login_kind: "terminal" })); await h.settle()
  const pasted = "Code copied — abc123#def456\n"
  await h.session.sendInput(pasted)
  assert.deepEqual(h.requests.find(r => "SendProviderLoginInput" in r), { SendProviderLoginInput: { login_id: "login-1", data_base64: text(pasted + "\r") } })
})

test("MP-08 / MP-09 / MP-10 / MP-11 a rejected full code keeps the attempt and replaces the sign-in challenge", async () => {
  const retryMessage = "The code was not accepted. Open provider sign-in again and copy a new code."
  const h = harness(start({ provider: "claude", login_kind: "terminal", verification_url: "https://auth.example.test/old" }), [() => status("running", { terminal_output_base64: text("Open https://auth.example.test/new"), message: retryMessage })])
  await h.settle()
  assert.equal(h.session.state.get().url, "https://auth.example.test/new")
  assert.equal((h.session.state.get() as { message?: string | null }).message, retryMessage)
  assert.equal(h.session.state.get().phase, "running")
  assert.notEqual(h.session.state.get().input, null)
  h.answers.push(() => status("running", { message: retryMessage })); h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().url, "https://auth.example.test/new", "output-less polls retain the latest challenge")
  await h.session.sendInput("abc123#newstate")
  assert.equal((h.session.state.get() as { message?: string | null }).message, null)
})

test("an API-key sign-in sends only the Vault entry's handle, never a value", async () => {
  const h = harness(start({ provider: "opencode", login_kind: "terminal", verification_url: null, user_code: null })); await h.settle()
  await h.session.useVaultEntry("opencode-key")
  assert.deepEqual(h.requests.filter(r => "SendProviderLoginVaultEntry" in r), [{ SendProviderLoginVaultEntry: { login_id: "login-1", credential_id: "opencode-key" } }])
  assert.equal(h.requests.some(r => "SendProviderLoginInput" in r), false)
})


test("a Claude challenge sends once and waits for the next authorization link", async () => {
  const oldUrl = "https://auth.example.test/old"
  const freshUrl = "https://auth.example.test/new"
  const challenge = (url: string) => status("running", {
    terminal_output_base64: url ? text(`Open ${url} and paste the code`) : "",
    interaction: { custom_choice: { id: "provider-response", label: "Sign-in code" } },
  })
  const h = harness(start({ provider: "claude", login_kind: "terminal", verification_url: null }), [() => challenge(oldUrl)])
  await h.settle()

  let sent = 0
  let accept!: () => void
  const received = new Promise<void>(resolve => { accept = resolve })
  h.model.loginInput = async () => { sent++; await received }
  const first = h.session.sendInput("abc123#oldstate")
  const duplicate = h.session.sendInput("abc123#oldstate")
  accept()
  await Promise.all([first, duplicate])
  assert.equal(sent, 1, "two submissions for one challenge produce one write")

  for (const url of [oldUrl, ""]) {
    h.answers.push(() => challenge(url)); h.timers.shift()!(); await h.settle()
    assert.equal(h.session.state.get().url, null)
    assert.equal(h.session.state.get().input, null)
    await h.session.sendInput("abc123#oldstate")
    assert.equal(sent, 1, "the submitted challenge stays closed")
  }

  h.answers.push(() => challenge(freshUrl)); h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().url, freshUrl)
  assert.equal(h.session.state.get().input?.label, "Sign-in code")
  await h.session.sendInput("abc123#newstate")
  assert.equal(sent, 2, "a new challenge can accept a new code")
})

test("row 1596 after the Claude code the Vault passphrase can be entered, also twice for a new Vault, until the token is stored", async () => {
  const url = "https://auth.example.test/setup"
  // The link can still stand in the terminal text while the kernel asks for the passphrase.
  for (const output of ["", text(`Open ${url} and paste the code`)]) {
    const asks = (id: string, label: string, message: string | null) => () => status("running", { terminal_output_base64: id === "provider-response" ? text(`Open ${url} and paste the code`) : output, message, interaction: { custom_choice: { id, label, placeholder: null } } })
    const code = asks("provider-response", "Sign-in code", null)
    const h = harness(start({ provider: "claude", login_kind: "terminal_setup_token", verification_url: null, user_code: null }), [code])
    const next = async (answer: () => Record<string, unknown>) => { h.answers.push(answer); h.timers.shift()!(); await h.settle() }
    const typed = () => h.requests.flatMap(r => "SendProviderLoginInput" in r ? [Buffer.from((r.SendProviderLoginInput as { data_base64: string }).data_base64, "base64").toString()] : [])
    await h.settle()
    await h.session.sendInput("code-1")
    await next(code)
    assert.equal(h.session.state.get().input, null, "the code is not asked for twice")

    await next(asks("passphrase", "Vault passphrase", "Choose a Chariox Vault passphrase."))
    const first = h.session.state.get()
    assert.deepEqual([first.input?.label, first.url, first.checking, first.message], ["Vault passphrase", null, false, "Choose a Chariox Vault passphrase."])
    await h.session.sendInput("made-up passphrase")
    await next(asks("passphrase", "Confirm vault passphrase", "Enter it again to confirm it."))
    assert.equal(h.session.state.get().input?.label, "Confirm vault passphrase")
    await h.session.sendInput("made-up passphrase")
    assert.deepEqual(typed(), ["code-1\r", "made-up passphrase\r", "made-up passphrase\r"])

    await next(() => status("succeeded"))
    assert.deepEqual([h.session.state.get().phase, h.session.state.get().input], ["succeeded", null])
  }
})

test("MP-08 / MP-09 / MP-10 / MP-11 a failed terminal sign-in clears stale links and reports a plain error even without a kernel message", async () => {
  const oauthUrl = "https://accounts.google.com/o/oauth2/auth?client_id=test&state=abc"
  const h = harness(
    start({ provider: "antigravity", login_kind: "terminal", verification_url: null, user_code: null }),
    [
      () => status("running", {
        provider: "antigravity",
        terminal_output_base64: text(`Open this link:\n\n  ${oauthUrl}\n\nThen paste the authorization code:`),
        interaction: { custom_choice: { id: "provider-response", label: "Sign-in code", placeholder: "Paste the code or callback URL" } },
      }),
      () => status("failed", {
        provider: "antigravity",
        terminal_output_base64: text(`Open this link:\n\n  ${oauthUrl}\n\nProvider account validation failed: duplicate\n`),
        message: null,
      }),
    ],
  )
  await h.settle()
  assert.equal(h.session.state.get().phase, "running")
  assert.equal(h.session.state.get().url, oauthUrl)
  assert.deepEqual(h.session.state.get().input, { label: "Sign-in code", placeholder: "Paste the code or callback URL" })

  h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().phase, "failed")
  assert.equal(h.session.state.get().url, null, "a failed sign-in must not leave stale sign-in links visible")
  assert.equal(h.session.state.get().input, null)
  assert.equal(h.session.state.get().error, "Sign-in did not finish. Try again.")
  assert.equal(h.timers.length, 0, "stops polling after failure")
})

test("MP-08 / MP-09 / MP-10 / MP-11 a failed terminal sign-in surfaces the kernel failure message as an error", async () => {
  const failure = "Sign-in could not finish. Please try again."
  const h = harness(
    start({ provider: "antigravity", login_kind: "terminal", verification_url: null, user_code: null }),
    [() => status("failed", { provider: "antigravity", message: failure })],
  )
  await h.settle()
  assert.equal(h.session.state.get().phase, "failed")
  assert.equal(h.session.state.get().url, null)
  assert.equal(h.session.state.get().error, failure)
})

test("Row 1151 sendInput enters checking state immediately and holds it across running polls until login settles", async () => {
  const oauthUrl = "https://accounts.google.com/o/oauth2/auth?client_id=test&state=row1151"
  const running = (extra = "") => status("running", {
    provider: "antigravity",
    terminal_output_base64: text(`Open ${oauthUrl}\n${extra}`),
    interaction: { custom_choice: { id: "provider-response", label: "Sign-in code", placeholder: "Paste the code or callback URL" } },
  })
  const h = harness(
    start({ provider: "antigravity", login_kind: "terminal", verification_url: null, user_code: null }),
    [() => running()],
  )
  await h.settle()
  assert.equal(h.session.state.get().checking, false)

  let releaseInput!: () => void
  const inputHeld = new Promise<void>(resolve => { releaseInput = resolve })
  h.model.loginInput = async () => { await inputHeld }

  const pending = h.session.sendInput("https://antigravity.google/oauth-callback?code=abc")
  assert.equal(h.session.state.get().checking, true, "checking starts immediately before the RPC settles")
  releaseInput()
  await pending
  assert.equal(h.session.state.get().checking, true, "checking stays active after loginInput resolves while kernel verifies")

  // Intermediate running poll while agy exchanges the token keeps checking true.
  h.answers.push(() => running("Exchanging token..."))
  h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().phase, "running")
  assert.equal(h.session.state.get().checking, true)

  // Settling to succeeded clears checking.
  h.answers.push(() => status("succeeded", { provider: "antigravity" }))
  h.timers.shift()!(); await h.settle()
  assert.equal(h.session.state.get().phase, "succeeded")
  assert.equal(h.session.state.get().checking, false)
})

test("Row 1151 checking clears immediately when sendInput fails or login fails", async () => {
  const h = harness(start({ provider: "antigravity", login_kind: "terminal", verification_url: null, user_code: null }))
  await h.settle()
  h.model.loginInput = async () => { throw Object.assign(Error("bad code"), { code: "provider_login_code_invalid" }) }
  await assert.rejects(h.session.sendInput("bad"))
  assert.equal(h.session.state.get().checking, false)
  assert.equal(h.session.state.get().error, "The code could not be read. Copy the whole code and try again.")
})

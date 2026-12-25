// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { localUiAccount } from "./local-ui-account.js"

const cloudOrigin = "https://cloud.example.test"
const started = { CloudRelayLoginStarted: { login: { api_url: cloudOrigin, device_code: "device", user_code: "ABCD-EFGH", verification_url: `${cloudOrigin}/activate?user_code=ABCD-EFGH`, expires_at: "2099-01-01T00:00:00Z", interval_seconds: 5 } } }
const polled = (status: string) => ({ CloudRelayLoginPolled: { result: { status, interval_seconds: 5 } } })
const refusal = (message: string) => new Error(`local transport \`sign in from the local page\` failed: ${message}`)

/** An account whose kernel gives `answers` in turn; the page's waits end when `tick` is called. `link`: how the way to the kernel is. */
function page(answers: unknown[], link: { linkUp?: () => Promise<void>; ready?: () => Promise<void> } = {}) {
  const sent: Record<string, unknown>[] = []
  const looks: Record<string, unknown>[] = []
  const waits: { readonly ms: number; readonly end: () => void }[] = []
  const ended: string[] = []
  let time = 0
  const account = localUiAccount({
    cloudOrigin, now: () => time, changed: (account, bringAlong) => { ended.push(bringAlong ? `${account}, everything along` : account) },
    wait: ms => new Promise(end => { waits.push({ ms, end }) }),
    linkUp: link.linkUp ?? (async () => {}), ready: link.ready ?? (async () => {}),
    async request(request) {
      // What other accounts have here is asked beside the sign-in and has its own tests.
      if ("AccountJoin" in request) { looks.push(request); throw new Error("unknown variant `AccountJoin`") }
      sent.push(request)
      const next = answers.shift()
      if (next instanceof Error) throw next
      return next
    },
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 0))
  return { account, sent, looks, waits, ended, reloads: () => ended.length, setTime: (value: number) => { time = value }, tick: async () => { waits.shift()!.end(); await settle() }, settle }
}
const signedOut = async (answers: unknown[]) => { const open = page([refusal("not linked"), ...answers]); await open.account.read(); return open }

test("the page shows the code, asks at the Cloud its kernel named, and opens anew once approved", async () => {
  const open = await signedOut([started, polled("authorization_pending"), polled("approved")])
  assert.deepEqual(open.account.state.get(), { phase: "signed-out" })
  await open.account.signIn()
  assert.deepEqual(open.account.state.get(), { phase: "waiting", code: "ABCD-EFGH", url: `${cloudOrigin}/activate?user_code=ABCD-EFGH` })
  assert.equal(open.waits[0]!.ms, 5000)
  await open.tick()
  assert.equal(open.account.state.get().phase, "waiting")
  await open.tick()
  assert.equal(open.account.state.get().phase, "finished")
  assert.deepEqual(open.ended, ["signed-in"])
  assert.equal(open.waits.length, 0, "asks no more")
  assert.deepEqual(open.sent.slice(1), [
    { StartCloudRelayLogin: { api_url: cloudOrigin, client_id: undefined, client_alias: undefined, machine_id: undefined } },
    ...Array(2).fill({ PollCloudRelayLogin: { api_url: cloudOrigin, device_code: "device", supports_access_denied: true } }),
  ])
})

test("an approval whose answer was lost still opens the page anew, a lost connection only waits", async () => {
  for (const words of ["this kernel is already linked to an account; sign out first to use another one", "user `local` cannot perform `use this kernel outside a room`"]) {
    const open = await signedOut([started, new Error("The machine is not connected."), refusal(words)])
    await open.account.signIn()
    await open.tick()
    assert.equal(open.account.state.get().phase, "waiting")
    await open.tick()
    assert.deepEqual(open.ended, ["signed-in"], words)
  }
})

test("while the kernel is away nothing is asked and nobody is called signed out; the answer comes with the link", async () => {
  let up = () => {}
  const open = page([{ CloudRelayStatus: { profile: { email: "owner@example.test", token_expires_at_ms: 1 } } }], { linkUp: () => new Promise(resolve => { up = resolve }) })
  void open.account.read()
  await open.settle()
  assert.deepEqual([open.account.state.get(), open.sent.length], [{ phase: "checking" }, 0])
  up()
  await open.settle()
  assert.deepEqual(open.account.state.get(), { phase: "signed-in", email: "owner@example.test" })
})

test("a sign-in waits for a kernel that is just coming back, and says so when it stays away", async () => {
  let back = () => {}, away = (_: Error) => {}
  const open = page([refusal("not linked"), started], { ready: () => new Promise((resolve, reject) => { back = resolve; away = reject }) })
  await open.account.read()
  void open.account.signIn()
  await open.settle()
  assert.deepEqual([open.account.state.get().phase, open.sent.length], ["starting", 1])
  away(new Error("Could not reach Desk. Try again when it is back."))
  await open.settle()
  assert.deepEqual(open.account.state.get(), { phase: "signed-out", problem: "Could not reach Desk. Try again when it is back." })
  assert.equal(open.sent.length, 1, "nothing is sent later")
  void open.account.signIn()
  await open.settle()
  back()
  await open.settle()
  assert.equal(open.account.state.get().phase, "waiting")
})

test("a denied, expired or cancelled sign-in ends without an account and can start again", async () => {
  for (const [status, words] of [["access_denied", /denied/], ["expired_token", /expired/]] as const) {
    const open = await signedOut([started, polled(status), started])
    await open.account.signIn()
    await open.tick()
    const state = open.account.state.get()
    assert.ok(state.phase === "signed-out" && words.test(state.problem ?? ""), status)
    await open.account.signIn()
    assert.equal(open.account.state.get().phase, "waiting")
    assert.equal(open.reloads(), 0)
  }
  const late = await signedOut([started, new Error("offline")])
  await late.account.signIn()
  late.setTime(Date.parse("2099-01-01T00:00:00Z"))
  await late.tick()
  assert.equal(late.account.state.get().phase, "signed-out", "an unreachable kernel does not keep a dead code")
  const cancelled = await signedOut([started, polled("approved")])
  await cancelled.account.signIn()
  cancelled.account.cancel()
  await cancelled.tick()
  assert.deepEqual(cancelled.account.state.get(), { phase: "signed-out" })
  assert.equal(cancelled.reloads(), 0)
})

test("without Cloud, or with an approval address that is no web page, the sign-in does not start and says so", async t => {
  t.mock.method(console, "error", () => {})
  const script = { CloudRelayLoginStarted: { login: { ...started.CloudRelayLoginStarted.login, verification_url: "javascript:alert(1)" } } }
  for (const answer of [new Error("dns"), script]) {
    const open = await signedOut([answer])
    await open.account.signIn()
    const state = open.account.state.get()
    assert.ok(state.phase === "signed-out" && /could not be reached/.test(state.problem ?? ""))
  }
})

test("a refused sign-out keeps the account and can be tried again; a done one opens the page anew", async t => {
  t.mock.method(console, "error", () => {})
  const profile = { email: "owner@example.test", token_expires_at_ms: 1 }
  const open = page([{ CloudRelayStatus: { profile } }, new Error("503"), "CloudRelayLoggedOut"])
  await open.account.read()
  assert.deepEqual(open.account.state.get(), { phase: "signed-in", email: "owner@example.test" })
  await open.account.signOut()
  const refused = open.account.state.get()
  assert.ok(refused.phase === "signed-in" && /still signed in, and everything on this device keeps working/.test(refused.problem ?? ""))
  assert.deepEqual(open.ended, [])
  await open.account.signOut()
  assert.deepEqual(open.ended, ["signed-out"])
})

test("an account that never connected is connected once", async () => {
  const open = page([{ CloudRelayStatus: { profile: { email: "owner@example.test" } } }, new Error("503")])
  await open.account.read()
  assert.deepEqual(open.sent[1], { ConnectCloudRelay: null })
  assert.equal(open.account.state.get().phase, "signed-in")
})

test("the wish to bring everything along goes with the sign-in it was made for", async () => {
  const open = await signedOut([started, started, polled("approved")])
  assert.deepEqual(open.looks, [{ AccountJoin: { action: "look" } }], "asked once it is known who is signed in")
  await open.account.signIn(true)
  open.account.cancel()
  await open.account.signIn()
  await open.tick()
  await open.tick()
  assert.deepEqual(open.ended, ["signed-in"], "a cancelled one leaves nothing behind")
  const along = await signedOut([started, polled("approved")])
  await along.account.signIn(true)
  await along.tick()
  assert.deepEqual(along.ended, ["signed-in, everything along"])
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import type { AccountApproval, AccountJoinAction, AccountJoinLine, AccountJoinView } from "@chariox/kernel-client/account-join"
import { localUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { subscribeStoredDraftsAdded } from "./data/prompt-draft-events.js"
import { CloudAccount } from "./settings-cloud-account.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

async function show(t: { after: (fn: () => Promise<void>) => void }, answers: unknown[], link: { linkUp?: () => Promise<void>; ready?: () => Promise<void>; join?: (action: AccountJoinAction) => AccountJoinView; bringAlong?: boolean } = {}) {
  const changes: [string, boolean][] = []
  const joins: AccountJoinAction[] = []
  const account = localUiAccount({
    cloudOrigin: "https://cloud.example.test", changed: (...change) => { changes.push(change) }, bringAlong: link.bringAlong ?? false,
    // A restart is waited for a second at a time, everything the person decides in the browser longer.
    wait: ms => ms === 1000 ? Promise.resolve() : new Promise(() => {}),
    linkUp: link.linkUp ?? (async () => {}), ready: link.ready ?? (async () => {}),
    async request(request) {
      if ("AccountJoin" in request) {
        if (!link.join) throw new Error("unknown variant `AccountJoin`")
        const action = request.AccountJoin as AccountJoinAction
        joins.push(action)
        return { AccountJoin: { view: link.join(action) } }
      }
      const next = answers.shift(); if (next instanceof Error) throw next; return next
    },
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  await act(async () => { root.render(<CloudAccount account={account} />) })
  await settle()
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  return { host, changes, joins, press: async (action: string) => { await act(async () => { document.querySelector<HTMLElement>(`[data-action="${action}"]`)!.click() }); await settle() } }
}

test("Connect an account shows the code and the way to its approval page", async t => {
  const { host, press } = await show(t, [new Error("not linked"), { CloudRelayLoginStarted: { login: { device_code: "device", user_code: "ABCD-EFGH", verification_url: "https://cloud.example.test/activate?user_code=ABCD-EFGH", expires_at: "2099-01-01T00:00:00Z", interval_seconds: 5 } } }])
  await press("connect-account")
  assert.equal(host.querySelector("code")!.textContent, "ABCD-EFGH")
  assert.equal(host.querySelector<HTMLAnchorElement>('[data-action="open-approval"]')!.href, "https://cloud.example.test/activate?user_code=ABCD-EFGH")
  assert.match(host.textContent!, /cloud\.example\.test\/activate and enter the code/)
  await press("cancel-sign-in")
  assert.ok(host.querySelector('[data-action="connect-account"]'))
})

test("while this device's kernel is away the account is not claimed either way; a try to connect says what is wrong", async t => {
  let up = () => {}
  const { host, press } = await show(t, [new Error("not linked")], { linkUp: () => new Promise(resolve => { up = resolve }), ready: async () => { throw new Error("Could not reach Desk. Try again when it is back.") } })
  assert.equal(host.querySelector<HTMLElement>("[data-cloud-account]")!.dataset.cloudAccount, "checking")
  assert.ok(!host.querySelector("button"))
  up()
  await settle()
  await press("connect-account")
  assert.equal(host.querySelector('[role="alert"]')!.textContent, "Could not reach Desk. Try again when it is back.")
  assert.ok(!host.querySelector<HTMLButtonElement>('[data-action="connect-account"]')!.disabled, "it can be tried again")
})

test("Sign out asks first, and a refusal offers Try again", async t => {
  t.mock.method(console, "error", () => {})
  const { host, press } = await show(t, [{ CloudRelayStatus: { profile: { email: "owner@example.test", token_expires_at_ms: 1 } } }, new Error("503"), "CloudRelayLoggedOut"])
  assert.match(host.textContent!, /owner@example\.test/)
  await press("sign-out")
  assert.match(host.textContent!, /Rooms, agents and website sign-ins stay/)
  assert.doesNotMatch(host.textContent!, /deletes the website sign-ins/)
  await press("confirm-sign-out")
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /still signed in/)
  assert.equal(host.querySelector('[data-action="sign-out"]')!.textContent, "Try again")
  await press("sign-out")
  assert.equal(host.querySelector<HTMLElement>("[data-cloud-account]")!.dataset.cloudAccount, "finished")
})

const signedIn = { CloudRelayStatus: { profile: { email: "now@example.test", token_expires_at_ms: 1 } } }
const earlier = (account: string, things: Partial<AccountJoinLine> = {}): AccountJoinLine => ({ account, rooms: 0, agents: 0, texts: 0, apps: 0, approval: { state: "none" }, ...things })
const dialog = () => document.querySelector<HTMLElement>("[data-account-join]")
const waiting: AccountApproval = { state: "waiting", user_code: "WXYZ-1234", verification_url: "https://cloud.example.test/activate?user_code=WXYZ-1234", until_ms: 9 }
const approved: AccountApproval = { state: "approved", until_ms: 9 }

test("with something of an account on the device, a sign-in first says what is not shown and offers to bring it along", async t => {
  const { host, press, changes } = await show(t, [new Error("not linked"), new Error("user `local` cannot perform `use this kernel outside a room`")], {
    join: () => ({ others: [earlier("a", { rooms: 21, agents: 30 }), earlier("b", { rooms: 1, texts: 1, apps: 12 }), earlier("c")] }),
  })
  assert.ok(!host.querySelector("[data-not-shown-here]"), "nobody is signed in whom it could be brought to")
  await press("connect-account")
  assert.match(host.textContent!, /With another account, 22 Rooms, 30 agents, 1 text, 12 Apps are not shown\. They stay stored\./)
  await press("cancel-before-sign-in")
  assert.ok(host.querySelector('[data-action="connect-account"]'))
  await press("connect-account")
  await press("sign-in-bring-along")
  assert.deepEqual(changes, [["signed-in", true]])
})

test("what other accounts have here is named, and nothing is said when there is nothing", async t => {
  const some = await show(t, [signedIn], { join: () => ({ current: earlier("now"), others: [earlier("a", { rooms: 14, agents: 17, texts: 17 }), earlier("b", { rooms: 1, apps: 2 }), earlier("c")] }) })
  assert.equal(some.host.querySelector("[data-not-shown-here]")!.textContent, "Not shown here: 15 Rooms, 17 agents, 17 texts, 2 Apps from 2 other accounts.")
  assert.ok(!dialog())
  const none = await show(t, [signedIn], { bringAlong: true, join: () => ({ current: earlier("now"), others: [earlier("c")] }) })
  assert.ok(!none.host.querySelector("[data-not-shown-here]") && !none.host.querySelector('[data-action="bring-together"]') && !dialog())
})

test("each account is approved on its own line, then everything is brought together", async t => {
  const now = { ...earlier("now", { rooms: 4 }), email: "now@example.test" }
  const a = earlier("a", { rooms: 10, agents: 9, first_used_ms: Date.UTC(2026, 11, 3, 12), last_used_ms: Date.UTC(2026, 11, 9, 12) })
  const b = earlier("b", { rooms: 9, texts: 4 })
  const views: AccountJoinView[] = [
    { current: now, others: [a, b] },
    { current: now, others: [{ ...a, approval: waiting }, b] },
    { current: now, others: [{ ...a, email: "earlier@example.test", approval: approved }, { ...b, approval: { state: "refused", reason: "This was denied in the browser." } }] },
    { current: { ...now, approval: approved }, others: [{ ...a, email: "earlier@example.test", approval: approved }, b] },
    { current: now, others: [a, b], last: { state: "ordered", accounts: ["a"] } },
    { current: now, others: [b], last: { state: "done", accounts: ["a"], apps_put_aside: ["mail"] } },
  ]
  const { host, joins, press } = await show(t, [signedIn], { bringAlong: true, join: () => views.shift()! })
  const row = (account: string) => dialog()!.querySelector<HTMLElement>(`[data-join-account="${account}"]`)!
  const approve = async (account: string) => { await act(async () => { row(account).querySelector<HTMLElement>('[data-action="approve-account"]')!.click() }); await settle() }
  const join = () => dialog()!.querySelector<HTMLButtonElement>('[data-action="join-accounts"]')!
  assert.match(row("a").textContent!, /^Account 1Used .*3.* – .*9.* · 10 Rooms, 9 agentsApprove$/, "opened by the sign-in; no address before the approval")
  assert.ok(join().disabled)
  await approve("a")
  assert.equal(row("a").querySelector("code")!.textContent, "WXYZ-1234")
  assert.equal(row("a").querySelector("a")!.href, "https://cloud.example.test/activate?user_code=WXYZ-1234")
  await approve("b")
  assert.match(row("a").textContent!, /^earlier@example\.test.*Approved$/)
  assert.equal(row("b").querySelector('[role="alert"]')!.textContent, "Can't be approved right now. This was denied in the browser. What it has here (9 Rooms, 4 texts) stays stored on this device and stays hidden. Nothing is lost; you can try again at any time.")
  assert.match(dialog()!.textContent!, /You are bringing along 10 Rooms, 9 agents\. Approve the account you use now, too\./)
  assert.ok(join().disabled, "the account in use approves too")
  await approve("now")
  assert.ok(!join().disabled, "the other one can stay behind")
  let readAgain = 0
  t.after(subscribeStoredDraftsAdded(() => { readAgain++ }))
  await press("join-accounts")
  await settle()
  assert.equal(readAgain, 1, "the page reads the drafts that came along")
  assert.deepEqual(joins.at(-3), { action: "approve", account: "now" })
  assert.deepEqual(joins.at(-2), { action: "join", accounts: ["a"] })
  assert.equal(dialog()!.querySelector('[role="status"]')!.textContent, "The approved accounts are together now. One App was put aside, with everything stored in it.")
  await press("close-account-join")
  assert.ok(!dialog())
  assert.match(host.textContent!, /The approved accounts are together now\./)
  assert.equal(host.querySelector("[data-not-shown-here]")!.textContent, "Not shown here: 9 Rooms, 4 texts from 1 other account.")
})

test("a refused order says that nothing was changed and leaves the dialog open", async t => {
  const view: AccountJoinView = { current: earlier("now", { approval: approved }), others: [earlier("a", { rooms: 1, approval: approved })] }
  const { press } = await show(t, [signedIn], { join: action => {
    if (action.action === "join") throw new Error("local transport `accounts.join` failed: two of these accounts are in the same Room, so they stay separate")
    return view
  } })
  await press("bring-together")
  await press("join-accounts")
  assert.equal(dialog()!.querySelector('[role="alert"]')!.textContent, "Nothing was changed: two of these accounts are in the same Room, so they stay separate")
  assert.ok(!dialog()!.querySelector<HTMLButtonElement>('[data-action="join-accounts"]')!.disabled)
})

test("two accounts with something in one App: the person says whose goes on, and learns what did not fit", async t => {
  const now = { ...earlier("now", { apps: 1, approval: approved }), email: "now@example.test" }
  const a = { ...earlier("a", { apps: 1, approval: approved }), email: "earlier@example.test" }
  const several = [{ app: "mail", name: "Mail", accounts: ["now", "a"] }]
  const views: AccountJoinView[] = [
    { current: now, others: [a], apps_in_several: several },
    { current: now, others: [a], last: { state: "ordered", accounts: ["a"] } },
    { current: now, others: [], last: { state: "done", accounts: ["a"], apps_put_aside: ["mail"], left_out: 2 } },
  ]
  const { joins, press } = await show(t, [signedIn], { bringAlong: true, join: () => views.shift()! })
  const join = () => dialog()!.querySelector<HTMLButtonElement>('[data-action="join-accounts"]')!
  const choice = dialog()!.querySelector<HTMLElement>('[data-choose-app="mail"]')!
  assert.equal(choice.querySelector("legend")!.textContent, "Whose Mail goes on?")
  assert.deepEqual([...choice.querySelectorAll("label")].map(label => label.textContent!.trim()), ["now@example.test", "earlier@example.test"])
  assert.match(choice.textContent!, /The other one is put aside: it stays stored on this device, but is not shown, and its connected accounts and permissions end\./)
  assert.match(dialog()!.querySelector("[data-join-limits]")!.textContent!, /the one of the account you use now stays; if it has text rules, so does its rule for all other numbers\. One account keeps up to 16 drafts\. The Desks on this page stay as they are\./)
  assert.ok(join().disabled, "nothing is chosen for the person")
  await act(async () => { choice.querySelector<HTMLInputElement>('input[value="a"]')!.click() })
  assert.ok(!join().disabled)
  await press("join-accounts")
  await settle()
  assert.deepEqual(joins[1], { action: "join", accounts: ["a"], apps: { mail: "a" } })
  assert.equal(dialog()!.querySelector('[role="status"]')!.textContent, "Everything is together now. One App was put aside, with everything stored in it. 2 unsent drafts or Desks did not fit and are not shown.")
})

test("when the page is not let back in after restart, the dialog stops spinning and offers a working Close button", async t => {
  let linkCalls = 0
  const view: AccountJoinView = { current: earlier("now", { approval: approved }), others: [earlier("a", { rooms: 1, approval: approved })] }
  const { press } = await show(t, [signedIn], {
    linkUp: async () => {
      linkCalls += 1
      // First two calls are CloudAccount.read() and others.look(); third is outcome() after join restart.
      if (linkCalls > 2) throw new Error("Chariox was restarted and this page was not let back in. Open Chariox again from its icon to check your accounts.")
    },
    join: action => action.action === "join"
      ? { current: earlier("now"), others: [earlier("a", { rooms: 1 })], last: { state: "ordered", accounts: ["a"] } }
      : view,
  })
  await press("bring-together")
  await press("join-accounts")
  await settle()
  const alert = dialog()!.querySelector('[data-account-join-disconnected]')
  assert.ok(alert, "expected disconnected alert in dialog")
  assert.match(alert.textContent!, /Open Chariox again from its icon/)
  assert.doesNotMatch(alert.textContent!, /Nothing was changed/, "must not claim nothing changed when outcome is unknown")
  assert.equal(dialog()!.querySelector('[data-action="join-accounts"]'), null, "Bring together button hidden when disconnected")
  const closeBtn = dialog()!.querySelector<HTMLButtonElement>('[data-action="close-account-join"]')!
  assert.equal(closeBtn.disabled, false, "Close button must be enabled")
  assert.equal(closeBtn.textContent, "Close")
  await press("close-account-join")
  assert.equal(dialog(), null, "Close button dismisses the dialog")
})

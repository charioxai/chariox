// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AccountApproval, AccountJoinLine, AccountJoinOutcome } from "@chariox/kernel-client/account-join"
import assert from "node:assert/strict"
import test from "node:test"
import { appsToChoose, localUiAccountJoin } from "./local-ui-account-join.js"

const line = (account: string, state: AccountApproval["state"] = "none", rooms = 2): AccountJoinLine => ({
  account, rooms, agents: 1, texts: 0, apps: 0,
  approval: state === "waiting" ? { state, user_code: "ABCD-EFGH", verification_url: "https://cloud.example.test/activate", until_ms: 9 }
    : state === "approved" ? { state, until_ms: 9 } : state === "refused" ? { state, reason: "This was denied in the browser." } : { state },
})
const view = (current: AccountJoinLine | undefined, others: AccountJoinLine[], last?: AccountJoinOutcome) => ({ AccountJoin: { view: { ...(current ? { current } : {}), others, ...(last ? { last } : {}) } } })
const refusal = (message: string) => new Error(`local transport \`accounts.join\` failed: ${message}`)
const settle = () => new Promise(resolve => setTimeout(resolve, 0))

/** The kernel gives `answers` in turn; the page's waits end when `tick` is called. */
function page(answers: unknown[], bringAlong = false) {
  const sent: unknown[] = []
  const waits: { readonly ms: number; readonly end: () => void }[] = []
  const joining = localUiAccountJoin({
    bringAlong, linkUp: async () => {}, wait: ms => new Promise(end => { waits.push({ ms, end }) }),
    async request(request) {
      sent.push(request.AccountJoin)
      const next = answers.shift()
      if (next instanceof Error) throw next
      return next
    },
  })
  return { joining, sent, waits, answers, tick: async () => { waits.shift()!.end(); await settle() } }
}

test("a kernel that does not know the question shows nothing", async () => {
  const { joining } = page([new Error("unknown variant `AccountJoin`")], true)
  await joining.look()
  assert.deepEqual([joining.state.get().view, joining.state.get().open], [null, false])
})

test("a sign-in to bring everything along opens the dialog once, and only if something is there", async () => {
  const some = page([view(line("now"), [line("earlier")]), view(line("now"), [line("earlier")])], true)
  await some.joining.look()
  assert.equal(some.joining.state.get().open, true)
  some.joining.close()
  await some.joining.look()
  assert.equal(some.joining.state.get().open, false)
  const none = page([view(line("now"), [{ ...line("earlier", "none", 0), agents: 0 }])], true)
  await none.joining.look()
  assert.equal(none.joining.state.get().open, false)
  const unasked = page([view(line("now"), [line("earlier")])])
  await unasked.joining.look()
  assert.equal(unasked.joining.state.get().open, false)
})

test("an open code is asked about until it is decided, and not after the dialog is closed", async () => {
  const { joining, sent, waits, tick } = page([
    view(line("now"), [line("earlier")]), view(line("now"), [line("earlier", "waiting")]),
    new Error("The machine is not connected."), view(line("now"), [line("earlier", "approved")]),
    view(line("now", "waiting"), [line("earlier", "approved")]),
  ])
  await joining.look()
  joining.open()
  await joining.approve("earlier")
  assert.equal(waits[0]!.ms, 5000)
  await tick()
  await tick()
  assert.equal(joining.state.get().view!.others[0]!.approval.state, "approved")
  assert.equal(waits.length, 0, "nothing is open any more")
  await joining.approve("now")
  joining.close()
  await tick()
  assert.equal(waits.length, 0)
  assert.deepEqual(sent, [{ action: "look" }, { action: "approve", account: "earlier" }, { action: "check" }, { action: "check" }, { action: "approve", account: "now" }])
})

test("why no code came is kept with its account until it is tried again", async t => {
  t.mock.method(console, "error", () => {})
  const { joining, answers } = page([view(line("now"), [line("a"), line("b")]), refusal("Chariox Cloud cannot approve this yet. Nothing was changed."), new Error("post failed with 503")])
  await joining.look()
  await joining.approve("a")
  await joining.approve("b")
  assert.deepEqual(joining.state.get().problems, { a: "Chariox Cloud cannot approve this yet. Nothing was changed.", b: "Chariox Cloud could not be reached." })
  answers.push(view(line("now"), [line("a", "waiting"), line("b")]))
  await joining.approve("a")
  assert.deepEqual(Object.keys(joining.state.get().problems), ["b"])
})

test("only approved accounts are brought together, and only with the signed-in one's approval", async () => {
  const without = page([view(line("now"), [line("a", "approved")])])
  await without.joining.look()
  await without.joining.join()
  assert.equal(without.sent.length, 1)

  const ordered: AccountJoinOutcome = { state: "ordered", accounts: ["a"] }
  const done: AccountJoinOutcome = { state: "done", accounts: ["a"], apps_put_aside: ["mail"] }
  const { joining, sent, tick } = page([
    view(line("now", "approved"), [line("a", "approved"), line("b", "refused")]), view(line("now"), [line("a"), line("b")], ordered),
    view(line("now"), [line("a"), line("b")], ordered), new Error("The machine is not connected."), view(line("now", "none", 4), [line("b")], done),
  ])
  await joining.look()
  joining.open()
  const joined = joining.join()
  await settle()
  joining.close()
  assert.deepEqual([joining.state.get().open, joining.state.get().joining], [true, true], "it cannot be closed meanwhile")
  await tick(); await tick(); await tick()
  await joined
  assert.deepEqual(sent[1], { action: "join", accounts: ["a"] })
  assert.deepEqual([joining.state.get().joining, joining.state.get().result, joining.state.get().problem], [false, done, undefined])
})

test("a refusal, a failed restart and a lost order each say why nothing was changed", async t => {
  t.mock.method(console, "error", () => {})
  const ready = view(line("now", "approved"), [line("a", "approved")])
  const failed: AccountJoinOutcome = { state: "failed", accounts: ["a"], reason: "local transport `accounts.join` failed: another account is signed in now" }

  const refused = page([ready, refusal("not enough free space: 9 MB needed, 1 MB free"), ready])
  await refused.joining.look()
  await refused.joining.join()
  assert.equal(refused.joining.state.get().problem, "not enough free space: 9 MB needed, 1 MB free")

  for (const [answer, last, words] of [
    [view(line("now"), [line("a")], { state: "ordered", accounts: ["a"] }), failed, "another account is signed in now"],
    [new Error("The kernel was not restarted: hot reload refused (busy)."), { ...failed, reason: "Chariox could not restart: busy" }, "Chariox could not restart: busy"],
    [new Error("The machine is not connected."), undefined, "The device did not take the order. Try again."],
  ] as const) {
    const open = page([ready, answer, view(line("now"), [line("a")], last)])
    await open.joining.look()
    const joined = open.joining.join()
    await settle()
    await open.tick()
    await joined
    assert.deepEqual([open.joining.state.get().joining, open.joining.state.get().problem, open.joining.state.get().result], [false, words, undefined])
  }
})

test("an earlier join is not taken for one whose answer was lost", async t => {
  t.mock.method(console, "error", () => {})
  const before: AccountJoinOutcome = { state: "done", accounts: ["old"] }
  const { joining, tick } = page([view(line("now", "approved"), [line("a", "approved")], before), new Error("The machine is not connected."), view(line("now"), [line("a")], before)])
  await joining.look()
  const joined = joining.join()
  await settle()
  await tick()
  await joined
  assert.deepEqual([joining.state.get().result, joining.state.get().problem], [undefined, "The device did not take the order. Try again."])
})

test("an App that several accounts use waits for the person's choice; one of an account that stays behind does not", async () => {
  const several = [{ app: "mail", name: "Mail", accounts: ["now", "a"] }, { app: "calendar", name: "Calendar", accounts: ["now", "b"] }]
  const answer = view(line("now", "approved"), [line("a", "approved"), line("b")])
  const { joining, sent } = page([{ AccountJoin: { view: { ...answer.AccountJoin.view, apps_in_several: several } } }, view(line("now"), [], { state: "ordered", accounts: ["a"] })])
  await joining.look()
  assert.deepEqual(appsToChoose(joining.state.get().view).map(({ app }) => app), ["mail"])
  await joining.join()
  joining.choose("mail", "b")
  await joining.join()
  assert.equal(sent.length, 1, "nothing is ordered before one of the two was chosen")
  joining.choose("mail", "a")
  joining.choose("calendar", "b")
  void joining.join()
  await settle()
  assert.deepEqual(sent[1], { action: "join", accounts: ["a"], apps: { mail: "a" } })
})

test("when the page is not let back in after the restart, the join ends cleanly instead of spinning", async () => {
  let linkCalls = 0
  const waits: (() => void)[] = []
  const answers: unknown[] = [
    view(line("now", "approved"), [line("a", "approved")]),
    view(line("now"), [line("a")], { state: "ordered", accounts: ["a"] }),
  ]
  const joining = localUiAccountJoin({
    bringAlong: false,
    wait: () => new Promise(resolve => { waits.push(resolve) }),
    linkUp: async () => {
      linkCalls += 1
      if (linkCalls > 1) throw new Error("Chariox was restarted and this page was not let back in. Open Chariox again from its icon to check your accounts.")
    },
    async request() { return answers.shift() },
  })
  await joining.look()
  joining.open()
  const joined = joining.join()
  await settle()
  assert.equal(joining.state.get().joining, true)
  waits.shift()!()
  await joined
  assert.deepEqual(
    [joining.state.get().joining, joining.state.get().result, joining.state.get().problem],
    [false, undefined, undefined],
  )
  assert.match(joining.state.get().disconnected ?? "", /Open Chariox again from its icon/)
  joining.close()
  assert.equal(joining.state.get().open, false, "Close works after the join ends disconnected")
})

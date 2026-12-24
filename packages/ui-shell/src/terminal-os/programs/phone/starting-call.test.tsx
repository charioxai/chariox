// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A phone's page that starts while a call rings: its machine's first answer names the call before the connection is there.
import "../../test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { createDataStore, deviceLockResource, personInboxResource, type DataStore, type KernelEntry, type KernelRequest, type OutlineKernel } from "@chariox/terminal-domain"
import { act, cleanup, render } from "@testing-library/react"

import { DataProvider } from "../../data/data-context.js"
import { inboxEntries, type InboxEntry } from "../../data/use-person-inbox.js"
import { startingCallMs, useStartingCalls, type StartingCalls } from "../../data/use-starting-calls.js"
import { fakeElementTiming } from "../../fake-element-timing.js"
import { FakeKernel, id, mount, reloadedData } from "../../shell-test-support.js"

test.afterEach(cleanup)

const phone = id("phone-1")
/** The call screen's code loads with the first call, which takes as long as this computer is busy: goes on as soon as the screen is there. */
async function appears(read: () => HTMLElement | null, what: string): Promise<HTMLElement> {
  for (const end = Date.now() + 45_000; Date.now() < end;) {
    const found = read()
    if (found) return found
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)) })
  }
  return assert.fail(what)
}

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 25)) })

const interaction = (callId = "c1", cardType = "incoming_call") => ({
  id: `call-ring-${callId}`, card_type: cardType, surface: "card", kind: "choice", level: "info",
  call: { number: "+491705550101", contact_name: null, machine_id: "phone", machine_name: "Phone" },
  title: "+491705550101", message: "Incoming call", requested_at_ms: Date.UTC(2026, 11, 11, 14, 15),
  choices: [{ id: "answer", label: "Answer", style: "primary" }, { id: "agent_answers", label: "Agent answers", style: "secondary" }, { id: "decline", label: "Decline", style: "danger" }],
})
/** The card as the machine sends it, in its first answer and in its Inbox. */
const card = (callId = "c1", cardType = "incoming_call") => ({
  card_id: `call-ring-${callId}`, session_id: "kernel-access", snoozed_until_ms: null,
  origin: { kind: "chariox", label: "Phone" }, delivery: "banner_and_sound", body: { needs_you: { interaction: interaction(callId, cardType) } },
})

const lockState = (locked: boolean) => ({
  pin_configured: true, locked, chariox_locked: locked, shell_locked: false, screen_blanked: false,
  auto_lock_secs: 300, failed_attempts: 0, enforced_for_client: true, do_not_disturb: false,
})

async function startingPage(t: TestContext, ringingCalls: unknown, callScreenDrawn?: (card: string, agoMs: number) => void, startsLocked = false, data?: DataStore) {
  const kernel = new FakeKernel(phone)
  let paint = () => {}
  const entries: KernelEntry[] = [{ kernelId: phone, displayName: "Phone", machineId: "phone", machineName: "phone", issuer: "kernel", presence: "online" }]
  const shell = await mount(t, { kernels: [kernel], entries, compact: true, localKernelId: phone, ringingCalls, ...(startsLocked ? { screenLock: lockState(true) } : {}), ...(callScreenDrawn ? { callScreenDrawn, beforeStart: ({ doc }) => { paint = fakeElementTiming(t, doc.defaultView!).paint } } : {}), ...(data ? { data } : {}) })
  await settle()
  return {
    kernel, shell,
    paint: () => act(async () => { paint() }),
    screen: () => shell.doc.querySelector<HTMLElement>("[data-incoming-call-fullscreen='call-ring-c1']"),
    button: (choice: string) => shell.doc.querySelector<HTMLButtonElement>(`[data-incoming-call-fullscreen] [data-choice-id='${choice}']`)!,
    tap: (choice: string) => shell.click(`[data-incoming-call-fullscreen='call-ring-c1'] [data-choice-id='${choice}']`),
    overLock: () => shell.doc.querySelector("[data-incoming-call-fullscreen]")?.getAttribute("data-over-lock") === "true",
    lock: async (locked: boolean) => { await act(async () => { shell.data.put(deviceLockResource, phone, undefined, lockState(locked)) }); await settle() },
    answers: () => kernel.requests.filter((request: KernelRequest) => "RespondToInteraction" in request).map(request => request.RespondToInteraction),
    connect: async () => { await act(async () => { kernel.setStatus({ state: "ready", protocol: 1051 }) }); await settle() },
  }
}

test("a call the first answer names is on screen before the connection, and the Inbox does not draw it again", async t => {
  const drawn: string[] = []
  const page = await startingPage(t, [card()], name => { drawn.push(name) })
  const early = await appears(page.screen, "no call screen while the page still connects")
  assert.equal(page.kernel.status().state, "connecting")
  assert.deepEqual([page.button("answer").disabled, page.button("decline").disabled], [false, false])
  await page.paint()

  page.kernel.kernelAccessInteractions = [interaction()]
  await page.connect()
  await page.paint()
  assert.ok(page.screen() === early, "the same screen, not a new one")
  assert.deepEqual(drawn, ["call-ring-c1"], "told the kernel once")
  assert.deepEqual(page.answers(), [])

  await page.tap("answer")
  await settle()
  assert.deepEqual(page.answers(), [{ session_id: "kernel-access", interaction_id: "call-ring-c1", choice_id: "answer", custom_reply: null }])
  assert.ok(page.screen() === null)
})

for (const choice of ["answer", "decline"]) test(`a tap on ${choice} before the connection waits for it and is sent once`, async t => {
  const page = await startingPage(t, [card()])
  await appears(page.screen, "no call screen before the connection")
  await page.tap(choice)
  await settle()
  assert.deepEqual(page.answers(), [], "nothing is sent before the Inbox confirms the call")
  assert.ok(page.screen(), "the call stays on screen")
  assert.equal(page.button(choice).disabled, true, "the button shows that the tap counts")

  page.kernel.kernelAccessInteractions = [interaction()]
  await page.connect()
  await settle()
  assert.deepEqual(page.answers(), [{ session_id: "kernel-access", interaction_id: "call-ring-c1", choice_id: choice, custom_reply: null }])
  assert.ok(page.screen() === null)
})

test("on a locked phone the call is drawn over the lock from the start, and the live lock and Inbox leave it where it is", async t => {
  const page = await startingPage(t, [card()], undefined, true)
  const early = await appears(page.screen, "no call screen before the connection")
  assert.ok(page.overLock(), "the buttons are where a locked screen has them")
  await page.tap("answer")
  await settle()
  assert.deepEqual(page.answers(), [])

  await page.lock(true)
  assert.ok(page.screen() === early, "the lock screen comes up behind the same call screen")
  assert.ok(page.overLock())
  page.kernel.kernelAccessInteractions = [interaction()]
  await page.connect()
  await settle()
  assert.deepEqual(page.answers(), [{ session_id: "kernel-access", interaction_id: "call-ring-c1", choice_id: "answer", custom_reply: null }])
  assert.ok(page.screen() === null)
})

test("a phone unlocked since the first answer shows the call as an unlocked one, and one that starts unlocked never as a locked one", async t => {
  const page = await startingPage(t, [card()], undefined, true)
  await appears(page.screen, "no call screen before the connection")
  await page.lock(false)
  assert.ok(page.screen())
  assert.equal(page.overLock(), false)

  const open = await startingPage(t, [card()])
  await appears(open.screen, "no call screen before the connection")
  assert.equal(open.overLock(), false)
})

test("a call that ended before the connection leaves the screen, and an early tap answers nothing and says so", async t => {
  const page = await startingPage(t, [card()])
  await appears(page.screen, "no call screen before the connection")
  await page.tap("answer")
  await page.connect()
  await settle()
  assert.deepEqual(page.answers(), [])
  assert.ok(page.screen() === null, "the call is over")
  assert.match(page.shell.doc.body.textContent ?? "", /The call was not answered\./)
})

for (const early of [true, false]) test(`on a reloaded page a call that ended leaves the screen with the first live Inbox, also when that equals the remembered one (${early ? "tapped" : "not tapped"})`, async t => {
  const before = await startingPage(t, undefined)
  await before.connect()
  const data = await reloadedData(before.shell)
  const remembered = data.view(personInboxResource, phone, undefined)
  assert.ok(remembered.state === "data" && !remembered.fresh, "the last page left its Inbox")

  const page = await startingPage(t, [card()], undefined, false, data)
  await appears(page.screen, "no call screen before the connection")
  if (early) await page.tap("answer")
  assert.ok(page.screen(), "the remembered Inbox decides nothing")
  await page.connect()
  await settle()
  const live = data.view(personInboxResource, phone, undefined)
  assert.ok(live.state === "data" && live.fresh && live.data === remembered.data, "the live Inbox says the same as the remembered one")
  assert.ok(page.screen() === null, "the call is over")
  assert.deepEqual(page.answers(), [])
  if (early) assert.match(page.shell.doc.body.textContent ?? "", /The call was not answered\./)
})

test("a missing, broken or other card in the first answer shows no call and the page starts", async t => {
  for (const named of [undefined, null, "call", {}, [], [null], [{ card_id: "x" }], [card("c1", "kernel_access")]]) await t.test(JSON.stringify(named)?.slice(0, 60) ?? "missing", async t => {
    const page = await startingPage(t, named)
    assert.ok(page.shell.doc.querySelector("[data-incoming-call-fullscreen]") === null)
    page.kernel.kernelAccessInteractions = [interaction()]
    await page.connect()
    await appears(page.screen, "a call in the Inbox shows as on every page")
  })
})

test("a call nobody confirms goes after ten seconds and its tap is given up, also when the Inbox comes later", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: Date.UTC(2026, 11, 11, 14, 15) })
  const kernel = { id: phone, name: "Phone", projects: [], availability: { listed: true }, connectivity: { state: "connecting" } } as unknown as OutlineKernel
  const data = createDataStore({ principal: "person-1", persistence: null })
  const named = [card()], kernels = [kernel]
  let calls!: StartingCalls
  function Calls({ ringing }: { readonly ringing: readonly InboxEntry[] }) {
    calls = useStartingCalls(named, phone, kernels, ringing)
    return null
  }
  const none: readonly InboxEntry[] = []
  const page = (ringing: readonly InboxEntry[]) => <DataProvider store={data}><Calls ringing={ringing} /></DataProvider>
  const view = render(page(none))
  assert.equal(calls.entries.length, 1)
  let outcome: InboxEntry | null | "waiting" = "waiting"
  void calls.confirmed(calls.entries[0]!).then(entry => { outcome = entry })

  await act(async () => { t.mock.timers.tick(startingCallMs - 1) })
  assert.equal(calls.entries.length, 1)
  assert.equal(outcome, "waiting")
  await act(async () => { t.mock.timers.tick(1) })
  assert.equal(calls.entries.length, 0)
  assert.equal(outcome, null)

  const inbox = personInboxResource.sanitize({ cards: named })!
  await act(async () => { data.put(personInboxResource, phone, undefined, inbox) })
  const live = inboxEntries([{ ...kernel, connectivity: { state: "connected" } } as OutlineKernel], new Map([[phone, inbox]]), Date.now())
  view.rerender(page(live))
  assert.equal(calls.entries.length, 0, "from here on the Inbox alone shows the call")
  assert.equal(await calls.confirmed(live[0]!), live[0])
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import type { KernelEntry, KernelEventRecord } from "@chariox/terminal-domain"
import { BANNER_AUTO_HIDE_MS } from "./notification-banner-state.js"
import { CALL_SETTLES_MS, setNotificationBannerImportForTests } from "./use-notification-banners.js"
import { FakeKernel, id, mount } from "./shell-test-support.js"

const callCard = {
  id: "call-ring-c1", card_type: "incoming_call", surface: "card", kind: "choice", level: "info",
  call: { number: "+491705550101", contact_name: null, machine_id: "oneplus", machine_name: "mobian" },
  title: "+491705550101", message: "Incoming call", requested_at_ms: Date.now(),
  choices: [{ id: "answer", label: "Answer", style: "primary" }, { id: "decline", label: "Decline", style: "danger" }],
}
const missed = (from: string, createdAtMs = Date.now()) => ({
  card_id: `phone:local:${from}`, session_id: "", snoozed_until_ms: null, delivery: "banner_and_sound",
  origin: { kind: "app", label: "Phone", app_id: "builtin:phone", app_name: "Phone" },
  body: { notice: {
    card_type: "missed_call_notice_origin_app", agent_id: `phone:${from}`, agent_name: null, title: from, body: null, link: null, priority: "high",
    origin: "kernel", created_at_ms: createdAtMs, read: false, seen_at_ms: null, folded: 0, action: null,
  } },
})

/** The phone with its sounds counted; `beat` lets the time pass in which a banner hides by itself. */
async function phone(t: TestContext, startsLocked = false) {
  let chimes = 0
  const real = Object.getOwnPropertyDescriptor(globalThis, "AudioContext")
  const part = { connect() {}, start() {}, stop() {}, frequency: { setValueAtTime() {}, exponentialRampToValueAtTime() {} }, gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} } }
  Object.defineProperty(globalThis, "AudioContext", { configurable: true, value: class {
    state = "running"; currentTime = 0
    constructor() { chimes += 1 }
    createOscillator() { return part }
    createGain() { return part }
    async close() {}
  } })
  t.after(() => { if (real) Object.defineProperty(globalThis, "AudioContext", real); else Reflect.deleteProperty(globalThis, "AudioContext") })
  const kernel = new FakeKernel(id("phone-1"))
  const studio = new FakeKernel(id("studio-1"))
  const entries: KernelEntry[] = [
    { kernelId: id("phone-1"), displayName: "Phone", machineId: "oneplus", machineName: "oneplus-6", issuer: "cloud", presence: "online" },
    { kernelId: id("studio-1"), displayName: "Studio", machineId: "studio", machineName: "studio", issuer: "cloud", presence: "online" },
  ]
  const shell = await mount(t, { kernels: [kernel, studio], entries, compact: true, localKernelId: id("phone-1") })
  const hides = new Map<unknown, () => void>(), settles = new Map<unknown, () => void>()
  const view = shell.doc.defaultView!
  const { setTimeout: later, clearTimeout: never } = view
  view.setTimeout = ((run: () => void, ms?: number) => {
    const held = ms === BANNER_AUTO_HIDE_MS ? hides : ms === CALL_SETTLES_MS ? settles : null
    const handle = later.call(view, held ? () => {} : run, ms)
    held?.set(handle, run)
    return handle
  }) as typeof view.setTimeout
  view.clearTimeout = (handle => { hides.delete(handle); settles.delete(handle); never.call(view, handle) }) as typeof view.clearTimeout
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1041 }); studio.setStatus({ state: "ready", protocol: 1041 }) })
  const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  const emit = (event: object) => act(async () => { kernel.emit(event as KernelEventRecord) })
  let revision = 0
  // A locked phone reads only its ringing calls; the rest of the list follows the unlock.
  let all: ReturnType<typeof missed>[] = [], locked = false
  const push = async () => {
    kernel.notices = locked ? [] : all
    await act(async () => { await kernel.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
    await settle()
  }
  const lock = async (next: boolean) => {
    locked = next
    const lock = { pin_configured: true, pin_length: 4, locked: next, chariox_locked: next, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: true }
    await emit({ event: "kernel_resource_changed", resource: "device_area", params: { area: "lock" }, revision: `lock-${++revision}`, body: { snapshot: { data: { result: { op: "lock", lock } } } } })
    await settle()
  }
  const studioNotices = async (...notices: ReturnType<typeof missed>[]) => {
    studio.notices = notices
    await act(async () => { await studio.pushResources([{ resource: "person_inbox", params: {}, known_revision: null }]) })
    await settle()
  }
  const elapse = async (held: Map<unknown, () => void>) => {
    const due = [...held.values()]
    held.clear()
    await act(async () => { for (const run of due) run() })
    await settle()
  }
  await studioNotices()
  if (startsLocked) await lock(true)
  await push()
  return {
    shell,
    chimes: () => chimes,
    banner: () => shell.doc.querySelector("[data-notification-banner] [data-banner-title]")?.textContent ?? null,
    /** The banner on the page has been there long enough to hide. */
    beat: () => elapse(hides),
    /** The machine has not said for a while whether the call was answered or is over. */
    noWord: () => elapse(settles),
    notices: async (...notices: ReturnType<typeof missed>[]) => { all = notices; await push() },
    studioNotices,
    /** The card goes and the notice comes in one change of the Inbox. */
    unanswered: async (...notices: ReturnType<typeof missed>[]) => { kernel.kernelAccessInteractions = []; all = notices; await push() },
    rings: async (ringing: boolean) => { kernel.kernelAccessInteractions = ringing ? [callCard] : []; await push() },
    calls: async (state: string | null) => {
      const call = { call_id: "c1", direction: "incoming", number: "+491705550101", state: { phase: state }, handler: { kind: state === "active" ? "person" : "none" }, started_at_ms: 1000 }
      const data = { event: "status", status: { modem: { state: "watching", modem_id: "0" }, open_calls: state ? [{ call, lines: [] }] : [] } }
      await emit({ event: "kernel_resource_changed", resource: "calls", params: {}, revision: `calls-${++revision}`, body: { snapshot: { data } } })
      await settle()
    },
    // The page hears of the unlock before it reads the whole list.
    lock: async (next: boolean) => { await lock(next); await push() },
  }
}

// First in this file: a process loads the banner code only once.
test("row 1546 an unlock and a call that come before the banner code is loaded count as well", async t => {
  let loaded = () => {}
  const gate = new Promise<void>(resolve => { loaded = resolve })
  setNotificationBannerImportForTests(() => gate.then(() => import("./notification-banner.js")))
  t.after(() => setNotificationBannerImportForTests(null))
  const p = await phone(t, true)
  const old = ["Anna", "Ben"].map(from => missed(from, Date.now() - 60_000))
  await p.notices(...old)
  await p.lock(false)
  await p.calls("ringing_in")
  await p.rings(true)
  const finn = missed("Finn")
  await p.notices(...old, finn)
  await p.rings(false)
  await p.calls("active")
  await act(async () => { loaded(); await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "in the call")
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Finn", 0], "what waited comes after the call, the old notices never")
  await p.beat()
  await p.notices(...old, finn, missed("Gina"))
  assert.deepEqual([p.banner(), p.chimes()], ["Gina", 1])
})

test("row 1546 what came while the phone was locked raises no banner and no chime after the unlock, so a call is the first thing seen and heard", async t => {
  const p = await phone(t)
  const waiting = [missed("Anna"), missed("Ben"), missed("Carla")]
  await p.lock(true)
  await p.notices(...waiting)
  await p.lock(false)
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "unlocked")
  await p.beat()
  await p.rings(true)
  assert.ok(p.shell.doc.querySelector("[data-incoming-call-fullscreen='call-ring-c1']"))
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "while the call rings")
  await p.rings(false)
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "after the call")
  await new Promise(resolve => setTimeout(resolve, 5))
  await p.notices(...waiting, missed("Dora"))
  assert.deepEqual([p.banner(), p.chimes()], ["Dora", 1], "a new one on the unlocked phone")
})

test("row 1546 a page that starts on a locked phone, as after a restart, raises nothing for the old notices it reads after the unlock", async t => {
  const p = await phone(t, true)
  const old = ["Anna", "Ben", "Carla", "Dora", "Emil"].map(from => missed(from, Date.now() - 60_000))
  await p.notices(...old)
  await p.rings(true)
  assert.ok(p.shell.doc.querySelector("[data-incoming-call-fullscreen='call-ring-c1']"), "a locked page reads only the call")
  await p.rings(false)
  await p.lock(false)
  for (let n = 0; n < 5; n += 1) {
    assert.deepEqual([p.banner(), p.chimes()], [null, 0])
    await p.beat()
  }
  await new Promise(resolve => setTimeout(resolve, 5))
  await p.notices(...old, missed("Finn"))
  assert.deepEqual([p.banner(), p.chimes()], ["Finn", 1], "a new one after the unlock")
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], [null, 1])
})

test("row 1546 while a call rings no banner shows and no chime sounds; what waited comes after the call, without a sound", async t => {
  const p = await phone(t)
  const [anna, ben, carla] = [missed("Anna"), missed("Ben"), missed("Carla")]
  await p.notices(anna, ben)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 1])
  await p.calls("ringing_in")
  await p.rings(true)
  assert.equal(p.banner(), null, "the banner makes room for the call")
  await p.notices(anna, ben, carla)
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], [null, 1])
  await p.rings(false)
  await p.calls("active")
  assert.deepEqual([p.banner(), p.chimes()], [null, 1], "the call goes on")
  await p.notices(anna, ben, carla, missed("Dora"))
  assert.deepEqual([p.banner(), p.chimes()], ["Dora", 1], "a new one shows in the call, without a sound")
  await p.beat()
  await p.calls(null)
  const after = []
  for (let n = 0; n < 4; n += 1) { after.push(p.banner()); await p.beat() }
  assert.deepEqual([after, p.chimes()], [["Anna", "Ben", "Carla", null], 1])
  await p.notices(missed("Anna"), ben, carla)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 2], "the next one sounds again, also from a caller who waited before")
})

test("row 1546 a notice that came without a sound during a call stays silent when the call ends while its banner still stands", async t => {
  const p = await phone(t)
  await p.calls("active")
  await p.notices(missed("Dora"))
  assert.deepEqual([p.banner(), p.chimes()], ["Dora", 0])
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Dora", 0])
})

// The kernel's order (publish_calls): the card goes, the notice comes, and only then the call leaves the list of calls.
test("row 1546 a call that nobody answers on the open phone leaves one banner with one chime", async t => {
  const p = await phone(t)
  await p.calls("ringing_in")
  await p.rings(true)
  await p.rings(false)
  const anna = missed("Anna")
  await p.notices(anna)
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "the call may still have been answered")
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 1], "the call is over")
  await p.beat()
  await p.calls("ringing_in")
  await p.rings(true)
  await p.rings(false)
  await p.notices(anna, missed("Ben"))
  await p.calls("active")
  assert.deepEqual([p.banner(), p.chimes()], ["Ben", 1], "an answered call: the new one shows without a sound")
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Ben", 1])
})

// The Inbox and the list of calls reach the page on their own ways, so the word can also come first.
test("row 1546 an unanswered call leaves its banner and sound also when the page hears of its end before the Inbox", async t => {
  const p = await phone(t)
  await p.calls("ringing_in")
  await p.rings(true)
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "the card is still up")
  await p.rings(false)
  const anna = missed("Anna")
  await p.notices(anna)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 1], "the card first, then the notice")
  await p.beat()
  await p.calls("ringing_in")
  await p.rings(true)
  await p.calls(null)
  await p.unanswered(anna, missed("Ben"))
  assert.deepEqual([p.banner(), p.chimes()], ["Ben", 2], "both in one change")
})

test("row 1546 a machine that never says that the unanswered call is over keeps its notice silent for a moment only", async t => {
  const p = await phone(t)
  await p.calls("ringing_in")
  await p.rings(true)
  await p.noWord()
  assert.equal(p.banner(), null, "a call that rings for long keeps its place")
  await p.rings(false)
  await p.notices(missed("Anna"))
  assert.deepEqual([p.banner(), p.chimes()], [null, 0])
  await p.noWord()
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 1])
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 1], "a late word changes nothing")
})

test("row 1546 a new notice right after one that waited while a call rang has its own banner and chime", async t => {
  const p = await phone(t)
  await p.calls("ringing_in")
  await p.rings(true)
  const anna = missed("Anna")
  await p.notices(anna)
  await p.rings(false)
  await p.calls(null)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 0], "it waited, so it comes without a sound")
  const ben = missed("Ben")
  await p.notices(anna, ben)
  assert.deepEqual([p.banner(), p.chimes()], ["Anna", 0], "one after the other")
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], ["Ben", 1])
  await p.beat()
  assert.deepEqual([p.banner(), p.chimes()], [null, 1])
})

test("row 1546 a new notice of another machine whose clock is behind this phone's raises its banner right after the unlock", async t => {
  const p = await phone(t)
  const anna = missed("Anna", Date.now() - 10_000)
  await p.lock(true)
  await p.studioNotices(anna)
  await p.lock(false)
  assert.deepEqual([p.banner(), p.chimes()], [null, 0], "it came while the phone was locked")
  await p.studioNotices(anna, missed("Ben", Date.now() - 10_000))
  assert.deepEqual([p.banner(), p.chimes()], ["Ben", 1])
})

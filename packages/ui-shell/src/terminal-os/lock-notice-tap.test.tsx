// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 1386: a tapped lock-screen notice ends where it came from. While the phone is locked its kernel serves the Inbox without
// notices, so right after the unlock the page still holds that copy; the full Inbox follows a moment later.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import test from "node:test"
import { act } from "react"

import { loadNotificationPreferences, saveNotificationPreferences } from "@chariox/terminal-os-model"

import { id, mount, type FakeKernel } from "./shell-test-support.js"

const lockCardId = (cardId: string) => createHash("sha256").update(`lock-card:${cardId}`).digest("hex").slice(0, 32)
const settle = (ms = 30) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
const until = async (done: () => boolean, what: string) => {
  for (let tries = 0; tries < 100; tries++) { if (done()) return; await settle() }
  assert.fail(what)
}

const notice = (card_id: string, session_id: string, origin: Record<string, unknown>, fields: Record<string, unknown>) => ({
  card_id, session_id, snoozed_until_ms: null, origin, delivery: "banner_and_sound",
  body: { notice: { card_id, card_type: "app_notification_notice_origin_app", session_id, agent_id: "app-notify:gone", agent_name: null, title: "Title", body: null, link: null, priority: "high", origin: "kernel", action: null, created_at_ms: 1_700_000_000_000, read: false, seen_at_ms: null, folded: 0, ...fields } },
})
const openPhone = { kind: "open_phone", kernel_id: "k1", call_id: "call-7", label: "Call back" }
const openMessages = { kind: "open_messages", kernel_id: "k1", thread_id: "thread-2", label: "Open" }
const missedCall = notice("missed-7", "", { kind: "app", label: "Phone", app_id: "builtin:phone", app_name: "Phone", item_target: openPhone },
  { card_type: "missed_call_notice_origin_app", agent_id: "phone:call-7", title: "Missed call", action: openPhone })
const callAgent = notice("call-agent-3", "room-1", { kind: "room_agent", label: "reviewer", agent_id: "agent-1", agent_name: "reviewer", room_title: "Release", item_target: { kind: "open_room", session_id: "room-1", agent_id: "agent-1" } },
  { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "reviewer", title: "Call finished", origin: "agent" })
const text = notice("sms-2", "", { kind: "app", label: "Messages", app_id: "builtin:messages", app_name: "Messages", item_target: openMessages },
  { card_type: "incoming_sms_notice_origin_kernel", agent_id: "sms:thread-2", title: "Text", action: openMessages })
/** Of an App that is no longer installed: nothing but the Inbox can show it. */
const goneApp = { kind: "app", label: "Old", app_id: "install:gone", app_name: "Old" }
const plain = notice("plain-5", "", goneApp, { title: "Plain" })

type Kind = "message" | "notice"
const emit = (kernel: FakeKernel, resource: string, params: Record<string, unknown>, data: unknown) => act(async () => {
  kernel.emit({ event: "kernel_resource_changed", resource, params, revision: JSON.stringify(data), body: { snapshot: { data } } } as never)
})
const fullInbox = (kernel: FakeKernel, cards: readonly unknown[]) => emit(kernel, "person_inbox", {}, { cards, mutes: [], app_rules: [] })

/** A locked phone without a PIN whose stack holds `tapped` and one more notice; `tap()` opens the stack, taps the notice and unlocks. */
async function lockedPhone(t: Parameters<typeof mount>[0], tapped: { readonly card_id: string }, kind: Kind) {
  const shell = await mount(t, { compact: true, url: "https://app.test/terminal?kiosk=1&top_inset=32&machine=k1",
    entries: [{ kernelId: id("k1"), machineId: "machine-1", displayName: "Phone", issuer: "cloud", presence: "online" }] })
  const { kernel, doc } = shell
  const open = { pin_configured: false, locked: false, chariox_locked: false, shell_locked: false, screen_blanked: false, failed_attempts: 0, enforced_for_client: true, cards: [] }
  const lockCard = (cardId: string, cardKind: Kind) => ({ card_id: lockCardId(cardId), kind: cardKind, title: "Notification", body: "Unlock to view", created_at_ms: 1_700_000_000_000 })
  const locked = { ...open, locked: true, chariox_locked: true, cards: [lockCard("another", "notice"), lockCard(tapped.card_id, kind)] }
  let lock = locked
  const send = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    const command = (request as { Device?: { command?: { op?: string; action?: string } } }).Device?.command
    if (command?.op === "lock") {
      if (command.action === "unlock") lock = open
      return { Device: { result: { op: "lock", lock } } } as T
    }
    // A read of the Inbox that the test does not stage would bring the notices too early.
    if ("GetPersonInbox" in request) return { PersonInbox: { cards: [], mutes: [], app_rules: [] } } as T
    return send<T>(request)
  }
  await act(async () => kernel.setStatus({ state: "ready", protocol: 1051 }))
  await settle()
  await emit(kernel, "device_area", { area: "lock" }, { result: { op: "lock", lock: locked } })
  await fullInbox(kernel, [])
  await until(() => doc.querySelector("[data-action='lock-expand-notifications']") !== null, "the lock screen shows its stack")
  return {
    ...shell,
    async tap() {
      await shell.click("[data-action='lock-expand-notifications']")
      await shell.click(`[data-lock-card='${lockCardId(tapped.card_id)}']`)
      // Row 3293: tapping a notification on a no-PIN lock screen must NOT unlock by itself;
      // the person must swipe up from the bottom edge to unlock and open the tapped target.
      assert.ok(doc.querySelector("[data-device-lock-screen]"), "tapping notice alone must keep phone locked")
      const lockEl = doc.querySelector<HTMLElement>("[data-device-lock-screen]")!
      lockEl.getBoundingClientRect = () => ({
        top: 0, left: 0, right: 390, bottom: 800, width: 390, height: 800, x: 0, y: 0, toJSON: () => ({}),
      })
      const win = doc.defaultView!
      const mkTouch = (y: number) => ({ identifier: 1, target: lockEl, clientX: 195, clientY: y, pageX: 195, pageY: y, screenX: 195, screenY: y })
      const start = mkTouch(780)
      const end = mkTouch(520)
      await act(async () => {
        const ev = new win.Event("touchstart", { bubbles: true, cancelable: true })
        Object.defineProperty(ev, "touches", { value: [start] })
        Object.defineProperty(ev, "changedTouches", { value: [start] })
        lockEl.dispatchEvent(ev)
      })
      await act(async () => {
        const ev = new win.Event("touchend", { bubbles: true, cancelable: true })
        Object.defineProperty(ev, "touches", { value: [] })
        Object.defineProperty(ev, "changedTouches", { value: [end] })
        lockEl.dispatchEvent(ev)
      })
      await until(() => doc.querySelector("[data-device-lock-screen]") === null, "the phone is open")
      await settle(80)
    },
    /** What this browser keeps of the windows, with the place each one was opened at. */
    saved: () => [...shell.storage.values.values()].join("\n"),
  }
}
const inboxOpen = (doc: Document) => doc.querySelector("[data-focused='true'] [data-notification-center]") !== null

test("a missed call's notice on the lock screen opens the list of calls", async t => {
  const phone = await lockedPhone(t, missedCall, "notice")
  await phone.tap()
  assert.equal(inboxOpen(phone.doc), false, "the page waits for the unlocked Inbox")
  await fullInbox(phone.kernel, [missedCall])
  await until(() => phone.doc.querySelector("[data-focused='true'][data-window-feature='phone']") !== null, "Phone is in front")
  assert.match(phone.saved(), /"phoneTab":"recents"/, "with its list of calls")
  assert.equal(inboxOpen(phone.doc), false)
})

test("a call agent's notice on the lock screen opens its Room", async t => {
  const phone = await lockedPhone(t, callAgent, "notice")
  await phone.tap()
  await fullInbox(phone.kernel, [callAgent])
  await until(() => phone.doc.querySelector("[data-focused='true'] [data-room-view]") !== null, "the Room is in front")
  assert.equal(inboxOpen(phone.doc), false)
})

test("the Room of a tapped notice shows no older notice of the same agent in its place", async t => {
  const phone = await lockedPhone(t, callAgent, "notice")
  await phone.tap()
  const older = { ...callAgent, card_id: "call-agent-2", body: { notice: { ...callAgent.body.notice, card_id: "call-agent-2", title: "The call before", created_at_ms: 1_699_999_000_000 } } }
  await fullInbox(phone.kernel, [callAgent, older])
  await until(() => phone.doc.querySelector("[data-focused='true'] [data-room-view]") !== null, "the Room is in front")
  // The machine has marked the tapped one as read.
  await fullInbox(phone.kernel, [{ ...callAgent, body: { notice: { ...callAgent.body.notice, read: true } } }, older])
  await settle(200)
  const shown = (cardId: string) => phone.doc.querySelector(`[data-focused='true'] [data-notice-card-id='${cardId}']`) !== null
  assert.equal(shown("call-agent-2"), false, "the older one waits in the Notification center")
  const newer = { ...older, card_id: "call-agent-4", body: { notice: { ...older.body.notice, card_id: "call-agent-4", created_at_ms: 1_700_000_500_000 } } }
  await fullInbox(phone.kernel, [older, newer])
  await until(() => shown("call-agent-4"), "one that comes later is shown")
})

test("a text's notice on the lock screen opens its own thread, not only Messages", async t => {
  const phone = await lockedPhone(t, text, "message")
  await phone.tap()
  await fullInbox(phone.kernel, [text])
  await until(() => phone.saved().includes("thread-2"), "the thread")
})

test("a notice whose App is gone opens the Inbox at that notice", async t => {
  const phone = await lockedPhone(t, plain, "notice")
  await phone.tap()
  // More newer notices than a phone draws at first.
  const newer = Array.from({ length: 30 }, (_, index) => notice(`newer-${index}`, "", goneApp, { title: `Newer ${index}`, created_at_ms: 1_700_000_100_000 + index }))
  await fullInbox(phone.kernel, [...newer, plain])
  await until(() => phone.doc.querySelector("[data-card-id='plain-5'][data-focused-card='true']") !== null, "the notice itself is shown")
})

test("a notice that is gone after the unlock opens the Inbox as soon as the unlocked Inbox is in", async t => {
  const phone = await lockedPhone(t, plain, "notice")
  await phone.tap()
  assert.equal(inboxOpen(phone.doc), false)
  const started = Date.now()
  await fullInbox(phone.kernel, [missedCall])
  await until(() => inboxOpen(phone.doc), "the Inbox")
  assert.ok(Date.now() - started < 2_000, "without waiting for the time limit")
})

test("a notice of a kind this browser hides opens the Inbox and leaves its other tabs usable", async t => {
  const hidden = notice("hidden-9", "", { kind: "chariox", label: "Chariox" }, { card_type: "provider_sign_in_notice_origin_kernel", agent_id: "provider-account:copy-1", title: "Hidden" })
  const phone = await lockedPhone(t, hidden, "notice")
  const { storage } = phone, prefs = loadNotificationPreferences(storage, "person-1")
  saveNotificationPreferences(storage, "person-1", { ...prefs, kinds: { ...prefs.kinds, chariox: { ...prefs.kinds.chariox, enabled: false } } })
  await phone.tap()
  await fullInbox(phone.kernel, [hidden, plain])
  await until(() => phone.doc.querySelector("article[data-card-id='plain-5']") !== null, "the Inbox")
  assert.ok(phone.doc.querySelector("article[data-card-id='hidden-9']") === null, "the hidden kind is not shown")
  await phone.click("[data-center-tab='subscriptions']")
  await settle(100)
  assert.equal(phone.doc.querySelector("[data-center-tab='subscriptions']")?.getAttribute("aria-selected"), "true")
})

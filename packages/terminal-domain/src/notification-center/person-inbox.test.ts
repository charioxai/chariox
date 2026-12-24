// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { startKernelResourceFeed } from "../data/kernel-feed.js"
import { createDataStore, persistBatchMs } from "../data/store.js"
import { flushPromises, manualTime, memoryPersistence } from "../data/test-support.js"
import type { KernelEventRecord, KernelId, KernelLink } from "../platform/kernel-link.js"
import {
  BUILTIN_MAIL_APP_ID,
  BUILTIN_MESSAGES_APP_ID,
  BUILTIN_PHONE_APP_ID,
  personInboxResource,
  setInboxCardStateRequest,
  setInboxMuteRequest,
} from "./person-inbox.js"
import { setAppNotificationRuleRequest } from "./app-notification-rules.js"

const permission = { surface: "card", card_type: "provider_native_permission", id: "p1", agent_id: "agent-1", kind: "permission", level: "info", title: "Allow tests?", message: "Run the tests", requested_at_ms: 2_000, choices: [{ id: "yes", label: "Allow once" }] }
const notice = { card_type: "notify_person_notice_origin_agent", agent_id: "agent-1", agent_name: "Reviewer", title: "PR review done", body: null, link: "https://example.com/pr/1", priority: "high", origin: "agent", created_at_ms: 3_000, read: false, folded: 0 }

test("NC-01 a kernel's Inbox reads as the Room's own interactions, and a card no pane would show is left out", () => {
  const inbox = personInboxResource.sanitize({ cards: [
    { card_id: "p1", session_id: "room-1", snoozed_until_ms: null, body: { needs_you: { interaction: permission } } },
    { card_id: "broken", session_id: "room-2", snoozed_until_ms: null, body: { needs_you: { interaction: { id: "broken" } } } },
    { card_id: "p1", snoozed_until_ms: null, body: { needs_you: { interaction: permission } } },
  ], mutes: [] })
  assert.deepEqual(inbox?.cards.map(card => card.kind === "needs_you" ? [card.roomId, card.cardId, card.interaction.agentId, card.interaction.requestedAtMs] : null), [["room-1", "p1", "agent-1", 2_000]])
  const ofApp = personInboxResource.sanitize({ cards: [{ card_id: "p1", session_id: "", snoozed_until_ms: null, body: { needs_you: { interaction: permission } } }], mutes: [] })
  assert.deepEqual(ofApp?.cards.map(card => [card.kind, card.roomId]), [["needs_you", ""]], "an App's request outside any Room is a card too")
  assert.deepEqual(personInboxResource.sanitize(inbox)?.cards, [], "a remembered question is live authority: it waits for the kernel")
  assert.equal(personInboxResource.sanitize({ nothing: true }), undefined)
})

test("NC-05 / NC-07 a notice, its snooze and the kernel's mutes read as the kernel sent them", () => {
  const inbox = personInboxResource.sanitize({ cards: [
    { card_id: "n1", session_id: "room-1", snoozed_until_ms: 9_000, body: { notice } },
    { card_id: "n2", session_id: "room-1", snoozed_until_ms: null, body: { notice: { ...notice, title: "" } } },
  ], mutes: [{ session_id: "room-1", agent_id: "agent-1" }, { session_id: "room-1" }] })
  assert.deepEqual(inbox, {
    cards: [{
      cardId: "n1",
      roomId: "room-1",
      snoozedUntilMs: 9_000,
      origin: {
        kind: "room_agent",
        label: "Reviewer",
        appId: null,
        appName: null,
        agentId: "agent-1",
        agentName: "Reviewer",
        roomTitle: null,
        itemTarget: { kind: "open_room", sessionId: "room-1", agentId: "agent-1" },
      },
      delivery: "center_only",
      kind: "notice",
      notice: { cardType: "notify_person_notice_origin_agent", agentId: "agent-1", agentName: "Reviewer", title: "PR review done", body: null, link: "https://example.com/pr/1", priority: "high", origin: "agent", action: null, createdAtMs: 3_000, read: false, seenAtMs: null, folded: 0 },
    }],
    mutes: [{ roomId: "room-1", agentId: "agent-1" }],
    appRules: [],
  })
  assert.deepEqual(personInboxResource.sanitize(inbox), inbox)
  assert.deepEqual(setInboxCardStateRequest(["n1"], { read: true }), { SetInboxCardState: { card_ids: ["n1"], change: { read: { read: true } } } })
  assert.deepEqual(setInboxCardStateRequest(["n1"], { snoozeUntilMs: null }), { SetInboxCardState: { card_ids: ["n1"], change: { snooze: { until_ms: null } } } })
  assert.deepEqual(setInboxMuteRequest({ roomId: "room-1", agentId: "agent-1" }, true), { SetInboxMute: { origin: { session_id: "room-1", agent_id: "agent-1" }, muted: true } })
})

test("NC-22 / NC-11 / NC-12 a failed run of the person's workflow and a subscription that stopped delivering read as the kernel derives them", () => {
  const run = (outcome: Record<string, unknown>) => ({ workflow_id: "w1", workflow_name: "release-pipeline", run_id: "run-3", run_number: 3, outcome, at_ms: 4_000 })
  const flag = (health: string) => ({ subscription_id: "sub-1", subscriber_name: "Tester", source_name: "Staging deploys", health, at_ms: null })
  const inbox = personInboxResource.sanitize({ cards: [
    { card_id: "run:run-3", session_id: "room-1", snoozed_until_ms: null, body: { workflow: run({ kind: "failed", reason: "step_needs_help", detail: "the tests need a token" }) } },
    { card_id: "run:run-4", session_id: "room-1", snoozed_until_ms: null, body: { workflow: run({ kind: "waiting", on: "provider_profile_unauthenticated", node_id: "n1" }) } },
    { card_id: "run:stopped", session_id: "room-1", snoozed_until_ms: null, body: { workflow: run({ kind: "failed", reason: "run_stopped", detail: "" }) } },
    { card_id: "flag:sub-1", session_id: "room-1", snoozed_until_ms: 5_000, body: { flag: flag("source_gone") } },
    { card_id: "flag:sub-2", session_id: "room-1", snoozed_until_ms: null, body: { flag: { ...flag("loop_stopped"), subscription_id: "sub-2", source_name: null, at_ms: 6_000 } } },
    { card_id: "flag:ok", session_id: "room-1", snoozed_until_ms: null, body: { flag: flag("ok") } },
  ], mutes: [] })
  assert.deepEqual(inbox?.cards, [], "Owner247894: run results belong to Workflows; stopped subscriptions are status, never cards")
  assert.deepEqual(personInboxResource.sanitize(inbox)?.cards, [], "both are derived live by the kernel, so a remembered one waits for it")
})

test("NC-01 a reloaded page asks the kernel for its questions again, even when the Inbox has not changed since", async () => {
  const kernel = "k1" as KernelId
  const disk = memoryPersistence(), time = manualTime()
  const inbox = { cards: [
    { card_id: "p1", session_id: "room-1", snoozed_until_ms: null, body: { needs_you: { interaction: permission } } },
    { card_id: "n1", session_id: "room-1", snoozed_until_ms: null, body: { notice } },
  ], mutes: [] }
  const first = createDataStore({ principal: "p", persistence: disk.persistence, ...time })
  first.put(personInboxResource, kernel, undefined, inbox as never, { revision: "r5" })
  time.advance(persistBatchMs); await flushPromises()

  const page = createDataStore({ principal: "p", persistence: disk.persistence, remembered: await disk.persistence.readAll("p") })
  const remembered = page.view(personInboxResource, kernel, undefined)
  assert.deepEqual(remembered.state === "data" && remembered.data.cards.map(card => card.cardId), ["n1"], "the remembered notice shows at once; the question waits for the kernel")
  const sent: unknown[] = []
  const events = new Set<(event: KernelEventRecord) => void>()
  const feed = startKernelResourceFeed()
  feed.attach({
    watchResources: async (watches: unknown) => { sent.push(watches); return [] },
    onEvent: (handler: (event: KernelEventRecord) => void) => { events.add(handler); return () => { events.delete(handler) } },
    onStatus: () => () => undefined,
    status: () => ({ state: "ready", protocol: 1012 }),
  } as unknown as KernelLink)
  feed.watch("person_inbox", {}, {
    snapshot: (value, revision) => page.put(personInboxResource, kernel, undefined, value as never, { revision }),
    unchanged: () => page.confirm(personInboxResource, kernel, undefined),
  }, page.revision(personInboxResource, kernel, undefined))
  await flushPromises()
  assert.deepEqual(sent.at(-1), [{ resource: "person_inbox", params: {}, known_revision: null }], "a copy without its questions is not the kernel's r5")
  for (const handler of events) handler({ event: "kernel_resource_changed", resource: "person_inbox", params: {}, revision: "r5", body: { snapshot: { data: inbox } } } as unknown as KernelEventRecord)
  const live = page.view(personInboxResource, kernel, undefined)
  assert.deepEqual(live.state === "data" && live.data.cards.map(card => card.cardId), ["p1", "n1"])
})

test("NC-24 a kernel operation's decision has no agent and still reaches the Inbox, placed with the agent it concerns", () => {
  const operation = { surface: "card", card_type: "provider_native_permission", id: "kop-1", kernel_operation_id: "kop-1", related_agent_id: "agent-1", kind: "choice", level: "info", title: "Agent needs your action", message: "Resume it to continue where it stopped, or cancel it.", requested_at_ms: 2_500, choices: [{ id: "resume", label: "Resume" }, { id: "cancel", label: "Cancel" }] }
  const unrelated = { ...operation, id: "kop-2", kernel_operation_id: "kop-2", related_agent_id: undefined }
  const inbox = personInboxResource.sanitize({ cards: [
    { card_id: "kop-1", session_id: "room-1", snoozed_until_ms: null, body: { needs_you: { interaction: operation } } },
    { card_id: "kop-2", session_id: "room-1", snoozed_until_ms: null, body: { needs_you: { interaction: unrelated } } },
  ], mutes: [] })
  assert.deepEqual(inbox?.cards.map(card => card.kind === "needs_you" ? [card.cardId, card.interaction.agentId, card.interaction.shownInAgentId] : null), [["kop-1", null, "agent-1"], ["kop-2", null, null]])
})

test("NC-25 a notice carries how many notices it folds, and a kernel that sends none folds none", () => {
  const read = (extra: Record<string, unknown>) => personInboxResource.sanitize({ cards: [{ card_id: "n1", session_id: "room-1", snoozed_until_ms: null, body: { notice: { ...notice, ...extra } } }], mutes: [] })?.cards.map(card => card.kind === "notice" ? card.notice.folded : -1)
  assert.deepEqual(read({ folded: 9 }), [9])
  assert.deepEqual(read({}), [0])
  assert.deepEqual(read({ folded: -3 }), [0])
})

test("cardtax519 a kernel's sign-in notice keeps its action when the remembered Inbox is read back", () => {
  const signIn = { card_type: "provider_sign_in_notice_origin_kernel", agent_id: "provider-account:copy-1", agent_name: null, title: "Sign in again on Laptop", body: null, link: null, priority: "high", origin: "kernel", created_at_ms: 4_000, read: false, folded: 0,
    action: { kind: "provider_sign_in", kernel_id: "kernel-1", provider: "codex", account_profile: "copy-1", label: "Sign in on Laptop" } }
  const fresh = personInboxResource.sanitize({ cards: [{ card_id: "provider-account:codex:copy-1", session_id: "", snoozed_until_ms: null, body: { notice: signIn } }], mutes: [] })
  const action = { kind: "provider_sign_in", kernelId: "kernel-1", provider: "codex", accountProfile: "copy-1", label: "Sign in on Laptop" }
  const card = fresh?.cards[0]
  assert.ok(card && card.kind === "notice")
  assert.deepEqual(card.notice.action, action, "read from the wire")
  // The resource persists its sanitized value and sanitizes it again when it adopts it.
  const restored = personInboxResource.sanitize(JSON.parse(JSON.stringify(fresh)))?.cards[0]
  assert.ok(restored && restored.kind === "notice")
  assert.deepEqual(restored.notice.action, action, "read back from what was remembered")
  assert.equal(restored.notice.origin, "kernel")
  assert.equal(restored.roomId, "", "a Room-less kernel notice survives the round trip")
})

test("row 884: a kernel_access_grant card with session_id kernel-access parses as needs_you", () => {
  const grant = {
    surface: "card",
    card_type: "kernel_access_grant",
    id: "g-grant",
    kernel_operation_id: "access-grant:g",
    kind: "permission",
    level: "warning",
    title: "Agent kernel access",
    message: "Codex wants access to this kernel.",
    asker_name: "Codex",
    choices: [
      { id: "refuse", label: "Deny", style: "danger" },
      { id: "approve", label: "Approve", requires_passkey: true },
    ],
    requested_at_ms: 4_500,
  }
  const inbox = personInboxResource.sanitize({
    cards: [{ card_id: "g-grant", session_id: "kernel-access", snoozed_until_ms: null, body: { needs_you: { interaction: grant } } }],
    mutes: [],
  })
  assert.equal(inbox?.cards.length, 1)
  const card = inbox!.cards[0]!
  assert.equal(card.kind, "needs_you")
  assert.equal(card.roomId, "kernel-access")
  assert.equal(card.cardId, "g-grant")
  assert.equal(card.interaction.cardType, "kernel_access_grant")
  assert.equal(card.interaction.agentId, null)
  assert.equal(card.interaction.askerName, "Codex")
  assert.deepEqual(card.interaction.choices.map(choice => [choice.id, choice.requiresPasskey]), [["refuse", false], ["approve", true]])
  assert.deepEqual(personInboxResource.sanitize(inbox)?.cards, [], "live authority: a remembered kernel access prompt waits for the kernel")
})

test("Row 1024: setInboxCardStateRequest serializes dismiss as { dismiss: {} }", () => {
  assert.deepEqual(
    setInboxCardStateRequest(["notice_1"], { dismiss: true }),
    { SetInboxCardState: { card_ids: ["notice_1"], change: { dismiss: {} } } },
  )
})

test("row 1926: a device signed in with a phone keeps Sign out, and pressing it asks the machine to sign it out", () => {
  const signedIn = { card_type: "notify_person_notice_origin_agent", agent_id: "phone-sign-in:signed_in:4000:s1", agent_name: null, title: "Firefox on Windows was signed in with Sam's phone", body: null, link: null,
    priority: "high", origin: "kernel", created_at_ms: 4_000, read: false, folded: 0, action: { kind: "sign_out_device", label: "Sign out" } }
  const wire = { cards: [{ card_id: signedIn.agent_id, session_id: "", snoozed_until_ms: null, body: { notice: signedIn } }], mutes: [] }
  const fresh = personInboxResource.sanitize(wire)
  for (const inbox of [fresh, personInboxResource.sanitize(JSON.parse(JSON.stringify(fresh)))]) {
    const card = inbox?.cards[0]
    assert.ok(card && card.kind === "notice")
    assert.deepEqual(card.notice.action, { kind: "sign_out_device", label: "Sign out" })
  }
  assert.deepEqual(
    setInboxCardStateRequest([signedIn.agent_id], { signOut: true }),
    { SetInboxCardState: { card_ids: [signedIn.agent_id], change: { sign_out: {} } } },
  )
})

test("row 1039: incoming SMS notice parses open_messages action and stays out of persisted browser storage", () => {
  const smsNotice = {
    card_type: "incoming_sms_notice_origin_kernel",
    agent_id: "sms:sms-thread-abc",
    agent_name: null,
    title: "Message from Casey",
    body: "Meet at 7pm",
    link: null,
    priority: "high",
    origin: "kernel",
    created_at_ms: 5_000,
    read: false,
    folded: 0,
    action: {
      kind: "open_messages",
      kernel_id: "phone-1",
      thread_id: "sms-thread-abc",
      label: "Open message from Casey",
    },
  }
  const inbox = personInboxResource.sanitize({
    cards: [{ card_id: "sms:alice:sms-thread-abc", session_id: "", snoozed_until_ms: null, body: { notice: smsNotice } }],
    mutes: [],
  })
  assert.ok(inbox)
  assert.equal(inbox.cards.length, 1)
  const card = inbox.cards[0]!
  assert.equal(card.kind, "notice")
  assert.deepEqual(card.notice.action, {
    kind: "open_messages",
    kernelId: "phone-1",
    threadId: "sms-thread-abc",
    label: "Open message from Casey",
  })
  const persisted = personInboxResource.persistData?.(inbox)
  assert.ok(persisted)
  assert.equal(persisted.cards.length, 0, "SMS notice bodies must never be persisted to browser storage")
})

test("row 1225: kernel origin, delivery, seen_at_ms, app_rules, OpenPhone/OpenApp, Seen, and SetAppNotificationRule round-trip", () => {
  const wire = {
    cards: [
      {
        card_id: "phone:alice:call-1",
        session_id: "",
        snoozed_until_ms: null,
        origin: {
          kind: "app",
          label: "Phone",
          app_id: BUILTIN_PHONE_APP_ID,
          app_name: "Phone",
          item_target: { kind: "open_phone", kernel_id: "phone-1", call_id: "call-1" },
        },
        delivery: "banner_and_sound",
        body: {
          notice: {
            card_type: "missed_call_notice_origin_app",
            agent_id: "phone:call-1",
            agent_name: null,
            title: "Missed call from Anna",
            body: "+491705550199",
            link: null,
            priority: "high",
            origin: "kernel",
            created_at_ms: 6_000,
            read: false,
            seen_at_ms: null,
            folded: 0,
            action: { kind: "open_phone", kernel_id: "phone-1", call_id: "call-1", label: "Open missed call from Anna" },
          },
        },
      },
      {
        card_id: "app:alice:com.chariox.mail:msg-1",
        session_id: "",
        snoozed_until_ms: null,
        origin: {
          kind: "app",
          label: "Mail",
          app_id: BUILTIN_MAIL_APP_ID,
          app_name: "Mail",
          item_target: { kind: "open_app", kernel_id: "mac-1", app_id: BUILTIN_MAIL_APP_ID, item_id: "msg-1", item_data: { messageId: "msg-1" } },
        },
        delivery: "center_only",
        body: {
          notice: {
            card_type: "app_notification_notice_origin_app",
            agent_id: "app:com.chariox.mail",
            agent_name: null,
            title: "Alice: Signed contract",
            body: "Attached.",
            link: null,
            priority: "normal",
            origin: "kernel",
            created_at_ms: 7_000,
            read: false,
            seen_at_ms: 7_500,
            folded: 0,
            action: { kind: "open_app", kernel_id: "mac-1", app_id: BUILTIN_MAIL_APP_ID, item_id: "msg-1", item_data: { messageId: "msg-1" }, label: "Open in Mail" },
          },
        },
      },
    ],
    mutes: [],
    app_rules: [
      { app_id: BUILTIN_PHONE_APP_ID, display_name: "Phone", rule: "banner_and_sound" },
      { app_id: BUILTIN_MAIL_APP_ID, display_name: "Mail", rule: "center_only" },
    ],
  }
  const parsed = personInboxResource.sanitize(wire)
  assert.ok(parsed)
  assert.equal(parsed.cards.length, 2)
  assert.equal(parsed.cards[0]!.origin.kind, "app")
  assert.equal(parsed.cards[0]!.origin.appId, BUILTIN_PHONE_APP_ID)
  assert.equal(parsed.cards[0]!.delivery, "banner_and_sound")
  assert.equal(parsed.cards[1]!.origin.appId, BUILTIN_MAIL_APP_ID)
  assert.equal(parsed.cards[1]!.delivery, "center_only")
  assert.equal(parsed.cards[1]!.kind === "notice" ? parsed.cards[1]!.notice.seenAtMs : null, 7_500)
  assert.deepEqual(parsed.appRules, [
    { appId: BUILTIN_PHONE_APP_ID, displayName: "Phone", rule: "banner_and_sound" },
    { appId: BUILTIN_MAIL_APP_ID, displayName: "Mail", rule: "center_only" },
  ])
  assert.deepEqual(personInboxResource.sanitize(parsed), parsed)
  assert.deepEqual(setInboxCardStateRequest(["n1"], { seen: true }), { SetInboxCardState: { card_ids: ["n1"], change: { seen: {} } } })
  assert.deepEqual(setAppNotificationRuleRequest(BUILTIN_MAIL_APP_ID, "off"), { SetAppNotificationRule: { app_id: BUILTIN_MAIL_APP_ID, rule: "off" } })
})

test("c#1673: personInboxResource defaults unread normal notices to banner_and_sound, preserves low priority, and keeps wire center_only", () => {
  const wire = {
    cards: [
      {
        card_id: "sms-quiet",
        session_id: "",
        snoozed_until_ms: null,
        delivery: "center_only",
        origin: { kind: "app", label: "Messages", app_id: BUILTIN_MESSAGES_APP_ID, app_name: "Messages" },
        body: {
          notice: {
            card_type: "incoming_sms_notice_origin_kernel",
            agent_id: "sms:thread-1",
            agent_name: null,
            title: "Message from Sam",
            body: "Quiet text",
            link: null,
            priority: "normal",
            origin: "kernel",
            created_at_ms: 6_000,
            read: false,
            folded: 0,
          },
        },
      },
      {
        card_id: "todo-default",
        session_id: "",
        snoozed_until_ms: null,
        origin: { kind: "app", label: "ToDo", app_id: "com.chariox.todo", app_name: "ToDo" },
        body: {
          notice: {
            card_type: "notify_person_notice_origin_agent",
            agent_id: "app-notify:inst-todo",
            agent_name: null,
            title: "ToDo: Call dentist",
            body: "Due now",
            link: null,
            priority: "normal",
            origin: "kernel",
            created_at_ms: 7_000,
            read: false,
            folded: 0,
          },
        },
      },
      {
        card_id: "low-fyi",
        session_id: "room-1",
        snoozed_until_ms: null,
        body: {
          notice: {
            card_type: "notify_person_notice_origin_agent",
            agent_id: "agent-1",
            agent_name: "Watcher",
            title: "Background log",
            body: null,
            link: null,
            priority: "low",
            origin: "agent",
            created_at_ms: 8_000,
            read: false,
            folded: 0,
          },
        },
      },
    ],
    mutes: [],
    app_rules: [{ app_id: BUILTIN_MESSAGES_APP_ID, display_name: "Messages", rule: "center_only" }],
  }
  const parsed = personInboxResource.sanitize(wire)
  assert.ok(parsed)
  assert.equal(parsed.cards.length, 3)
  assert.equal(parsed.cards[0]?.delivery, "center_only")
  assert.equal(parsed.cards[1]?.delivery, "banner_and_sound")
  assert.equal(parsed.cards[2]?.delivery, "center_only")
  assert.equal(parsed.cards[2]?.kind === "notice" ? parsed.cards[2].notice.priority : null, "low")
  assert.deepEqual(personInboxResource.sanitize(parsed), parsed)
})

test("personInboxResource preserves origin.item_target and open_app/open_phone notice actions across wire and remembered formats", () => {
  const wire = {
    cards: [
      {
        card_id: "mail-item-1",
        session_id: "",
        snoozed_until_ms: null,
        delivery: "banner_and_sound",
        origin: {
          kind: "app",
          label: "Mail",
          app_id: "com.chariox.mail",
          app_name: "Mail",
          item_target: {
            kind: "open_app",
            kernel_id: "k1",
            app_id: "com.chariox.mail",
            item_id: "msg-42",
            item_data: { folder: "INBOX" },
          },
        },
        body: {
          notice: {
            card_type: "notify_person_notice_origin_agent",
            agent_id: "app:com.chariox.mail",
            agent_name: null,
            title: "Invoice ready",
            body: "See attached",
            link: null,
            priority: "normal",
            origin: "kernel",
            action: {
              kind: "open_app",
              kernel_id: "k1",
              app_id: "com.chariox.mail",
              item_id: "msg-42",
              item_data: { folder: "INBOX" },
              label: "Open in Mail",
            },
            created_at_ms: 9_000,
            read: false,
            folded: 0,
          },
        },
      },
      {
        card_id: "missed-call-1",
        session_id: "",
        snoozed_until_ms: null,
        delivery: "banner_and_sound",
        origin: {
          kind: "app",
          label: "Phone",
          app_id: "builtin:phone",
          app_name: "Phone",
          item_target: { kind: "open_phone", kernel_id: "k1", call_id: "call-7" },
        },
        body: {
          notice: {
            card_type: "notify_person_notice_origin_agent",
            agent_id: "phone:missed",
            agent_name: null,
            title: "Missed call from Anna",
            body: null,
            link: null,
            priority: "high",
            origin: "kernel",
            action: { kind: "open_phone", kernel_id: "k1", call_id: "call-7", label: "Call back" },
            created_at_ms: 9_500,
            read: false,
            folded: 0,
          },
        },
      },
    ],
    mutes: [],
  }
  const parsed = personInboxResource.sanitize(wire)
  assert.ok(parsed)
  assert.equal(parsed.cards.length, 2)
  assert.deepEqual(parsed.cards[0]?.origin.itemTarget, {
    kind: "open_app",
    kernelId: "k1",
    appId: "com.chariox.mail",
    itemId: "msg-42",
    itemData: { folder: "INBOX" },
  })
  assert.deepEqual(parsed.cards[0]?.kind === "notice" ? parsed.cards[0].notice.action : null, {
    kind: "open_app",
    kernelId: "k1",
    appId: "com.chariox.mail",
    itemId: "msg-42",
    itemData: { folder: "INBOX" },
    label: "Open in Mail",
  })
  assert.deepEqual(parsed.cards[1]?.origin.itemTarget, { kind: "open_phone", kernelId: "k1", callId: "call-7" })
  assert.deepEqual(parsed.cards[1]?.kind === "notice" ? parsed.cards[1].notice.action : null, {
    kind: "open_phone",
    kernelId: "k1",
    callId: "call-7",
    label: "Call back",
  })
  const roundTrip = personInboxResource.sanitize(JSON.parse(JSON.stringify(parsed)))
  assert.deepEqual(roundTrip?.cards[0]?.origin.itemTarget, parsed.cards[0]?.origin.itemTarget)
  assert.deepEqual(roundTrip?.cards[1]?.origin.itemTarget, parsed.cards[1]?.origin.itemTarget)
})

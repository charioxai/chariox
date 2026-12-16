import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { runInbox, type InboxSend } from "./inbox-command.js"
import type { InboxCardEntry } from "./inbox-model.js"

const notice = (card_id: string, group: string | null, created_at_ms: number, read = false, body = "Full text"): InboxCardEntry => ({
  card: { card_id, session_id: "room-1", origin: { kind: "room_agent", label: "Reviewer · Repo" }, body: { notice: { title: card_id, body, read, created_at_ms } } },
  section: "information",
  group,
  actions: [{ kind: read ? "unread" : "read" }, { kind: "dismiss" }, { kind: "snooze" }],
})

const question: InboxCardEntry = {
  card: { card_id: "ask-1", session_id: "room-9", origin: { kind: "room_agent", label: "Builder · Release" }, body: { needs_you: { interaction: { title: "Ship it?", message: "Release 1.2 is ready", requested_at_ms: 1 } } } },
  section: "needs_you",
  group: "Release",
  actions: [
    { kind: "answer", choice_id: "yes", label: "Approve" },
    { kind: "answer", choice_id: "pay", label: "Pay", needs_passkey: true },
    { kind: "snooze" },
  ],
}

/** This machine (b3) holds two notices, the Mac a question and a notice; `gateway: false` has no relay link. */
function kernels(options: { gateway?: boolean } = {}) {
  const sent: { body: Record<string, unknown>; kernel?: string | undefined }[] = []
  const here = [notice("note-old", "Repo", 5, true), notice("note-new", "Repo", 9)]
  const mac = [question, notice("mac-note", null, 7)]
  const answer = (kernel_id: string, machine: string, entries: InboxCardEntry[], filter: { card_id?: string }) =>
    ({ InboxCards: { kernel_id, machine, entries: entries.filter(entry => !filter.card_id || entry.card.card_id === filter.card_id) } })
  const send: InboxSend = async (body, kernel) => {
    sent.push({ body, kernel })
    const list = (body as { ListInboxCards?: { filter: { card_id?: string } } }).ListInboxCards
    if (!list) return { Ok: body }
    if (kernel === undefined) return answer("kernel-b3", "b3", here, list.filter)
    if (kernel !== "all") throw new Error("one machine is asked only by name")
    if (options.gateway === false) throw new CommandFailure("kernel_not_available", "This computer's Chariox kernel cannot forward to other kernels; update it.")
    return { GatewayFanOut: { results: [
      { kernel: "mac", kernel_id: "kernel-mac", outcome: "answered", response: answer("kernel-mac", "mac", mac, list.filter) },
      { kernel: "phone", kernel_id: "kernel-phone", outcome: "failed", error: { code: "kernel_offline", message: "phone is offline", retryable: true } },
    ] } }
  }
  return { send, sent }
}

test("inbox list merges every machine as the center shows it: needs you first, then newest first", async () => {
  const { send } = kernels()
  const listed = await runInbox({ verb: "list" }, send) as { cards: Record<string, unknown>[]; unavailable: unknown[] }
  assert.deepEqual(listed.cards.map(card => [card.machine, card.card_id, card.group]), [
    ["mac", "ask-1", "mac › Release"],
    ["b3", "note-new", "b3 › Repo"],
    ["mac", "mac-note", "mac"],
    ["b3", "note-old", "b3 › Repo"],
  ])
  assert.deepEqual(listed.cards[0]!.actions, ["Approve", "Pay (the person only)", "snooze"])
  assert.equal(listed.cards[0]!.title, "Ship it?")
  assert.equal(listed.cards[0]!.preview, "Release 1.2 is ready")
  assert.deepEqual(listed.unavailable, [{ machine: "phone", reason: "phone is offline" }])
})

test("inbox list without a relay link still lists this machine and says the others are missing", async () => {
  const { send } = kernels({ gateway: false })
  const listed = await runInbox({ verb: "list" }, send) as { cards: Record<string, unknown>[]; unavailable: { machine: string }[] }
  assert.deepEqual(listed.cards.map(card => card.card_id), ["note-new", "note-old"])
  assert.equal(listed.unavailable[0]!.machine, "other machines")
})

test("inbox list sends the filter to every machine", async () => {
  const { send, sent } = kernels()
  await runInbox({ verb: "list", filter: { section: "needs_you", unread: true } }, send)
  assert.deepEqual(sent.map(entry => entry.body), [
    { ListInboxCards: { filter: { section: "needs_you", unread: true } } },
    { ListInboxCards: { filter: { section: "needs_you", unread: true } } },
  ])
})

test("inbox act answers a card on the machine that holds it, by its label", async () => {
  const { send, sent } = kernels()
  const done = await runInbox({ verb: "act", cardId: "ask-1", choice: "approve" }, send) as { machine: string }
  assert.equal(done.machine, "mac")
  assert.deepEqual(sent.at(-1), { body: { RespondToInteraction: { session_id: "room-9", interaction_id: "ask-1", choice_id: "yes" } }, kernel: "kernel-mac" })
})

test("inbox read and dismiss change a card on this machine with the center's own request", async () => {
  const { send, sent } = kernels()
  await runInbox({ verb: "read", cardId: "note-new" }, send)
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["note-new"], change: { read: { read: true } } } }, kernel: undefined })
  await runInbox({ verb: "dismiss", cardId: "mac-note" }, send)
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["mac-note"], change: { dismiss: {} } } }, kernel: "kernel-mac" })
})

test("inbox show gives the whole card and its actions", async () => {
  const { send } = kernels()
  const shown = await runInbox({ verb: "show", cardId: "note-new" }, send) as { machine: string; group: string; card: InboxCardEntry["card"]; actions: unknown[] }
  assert.equal(shown.machine, "b3")
  assert.equal(shown.group, "b3 › Repo")
  assert.deepEqual(shown.card.body, { notice: { title: "note-new", body: "Full text", read: false, created_at_ms: 9 } })
  assert.deepEqual(shown.actions, [{ kind: "read" }, { kind: "dismiss" }, { kind: "snooze" }])
})

test("inbox refuses what the card does not take, a passkey answer, and a card that is gone", async () => {
  const { send } = kernels()
  await assert.rejects(runInbox({ verb: "act", cardId: "note-new", choice: "approve" }, send), (error: CommandFailure) => error.code === "usage" && error.message.includes("read, dismiss"))
  await assert.rejects(runInbox({ verb: "act", cardId: "ask-1", choice: "Pay" }, send), (error: CommandFailure) => error.code === "kernel_access_human_only")
  await assert.rejects(runInbox({ verb: "read", cardId: "gone" }, send), (error: CommandFailure) => error.code === "inbox_card_not_found" && error.message.includes("phone (phone is offline)"))
})

test("inbox clear dismisses the notices of one group and never what needs the person", async () => {
  const { send, sent } = kernels()
  const cleared = await runInbox({ verb: "clear", group: "b3 › Repo" }, send)
  assert.deepEqual(cleared, { changed: [{ machine: "b3", card_ids: ["note-new", "note-old"] }] })
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["note-new", "note-old"], change: { dismiss: {} } } }, kernel: undefined })
  await assert.rejects(runInbox({ verb: "clear", group: "mac › Release" }, send), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runInbox({ verb: "clear", group: "nowhere" }, send), (error: CommandFailure) => error.code === "inbox_group_not_found" && error.message.includes("mac › Release"))
})

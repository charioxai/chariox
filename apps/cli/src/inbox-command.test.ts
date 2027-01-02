import assert from "node:assert/strict"
import test from "node:test"
import { CommandFailure } from "./agent-command-table.js"
import { runInbox, type InboxSend } from "./inbox-command.js"
import { rowOf, type InboxCardAction, type InboxCardEntry } from "./inbox-model.js"

const change = (card_id: string, id: string, label: string, value: unknown): InboxCardAction =>
  ({ id, label, run: { send: { request: { SetInboxCardState: { card_ids: [card_id], change: value } } } } })

const notice = (card_id: string, group: string | null, created_at_ms: number, read = false, high = false): InboxCardEntry => ({
  card: { card_id, session_id: "room-1", origin: { kind: "room_agent", label: "Reviewer · Repo" }, body: { notice: { title: card_id, body: "Full text", read, created_at_ms } } },
  section: "information",
  group,
  rank: [2, high ? 0 : 1, -created_at_ms],
  actions: [read ? change(card_id, "unread", "Mark unread", { read: { read: false } }) : change(card_id, "read", "Mark read", { read: { read: true } }), change(card_id, "dismiss", "Dismiss", { dismiss: {} })],
})

const respond = (choice_id: string) => ({ RespondToInteraction: { session_id: "room-9", interaction_id: "ask-1", choice_id } })
const question: InboxCardEntry = {
  card: { card_id: "ask-1", session_id: "room-9", origin: { kind: "room_agent", label: "Builder · Release" }, body: { needs_you: { interaction: { title: "Ship it?", message: "Release 1.2 is ready", requested_at_ms: 1 } } } },
  section: "needs_you",
  group: "Release",
  rank: [0, 0, -1],
  actions: [
    { id: "yes", label: "Approve", run: { send: { request: respond("yes") } } },
    { id: "other", label: "Something else", run: { send: { request: respond("other"), takes_reply: true } } },
  ],
}
const vault: InboxCardEntry = {
  ...question,
  card: { ...question.card, card_id: "pay-1" },
  rank: [0, 0, -2],
  actions: [{ id: "pay", label: "Pay", run: { person_only: { reason: "it approves a payment" } } }],
}

/** This machine (b3) holds two notices, the Mac decisions and an older high-priority notice; `gateway: false` has no relay link. */
function kernels(options: { gateway?: boolean } = {}) {
  const sent: { body: Record<string, unknown>; kernel?: string | undefined }[] = []
  const here = [notice("note-old", "Repo", 5, true), notice("note-new", "Repo", 9)]
  const mac = [question, vault, notice("mac-urgent", null, 3, false, true)]
  const answer = (kernel_id: string, machine: string, entries: InboxCardEntry[], filter: { card_ids?: string[] }) =>
    ({ InboxCards: { kernel_id, machine, entries: entries.filter(entry => !filter.card_ids || filter.card_ids.includes(entry.card.card_id)), mutes: machine === "b3" ? [{ session_id: "room-1", agent_id: "agent-1" }] : [] } })
  const send: InboxSend = async (body, kernel) => {
    sent.push({ body, kernel })
    const list = (body as { ListInboxCards?: { filter: { card_ids?: string[] } } }).ListInboxCards
    if (!list) return { Ok: body }
    if (kernel === undefined) return answer("kernel-b3", "b3", here, list.filter)
    if (kernel === "Mac") return answer("kernel-mac", "mac", mac, list.filter)
    if (kernel === "b3") throw new CommandFailure("kernel_unknown", "No kernel named b3")
    if (kernel !== "all") throw new Error(`unexpected kernel ${kernel}`)
    if (options.gateway === false) throw new CommandFailure("kernel_not_available", "This computer's Chariox kernel cannot forward to other kernels; update it.")
    // An access-grant holder's "all" is the other kernels.
    return { GatewayFanOut: { results: [
      { kernel: "mac", kernel_id: "kernel-mac", outcome: "answered", response: answer("kernel-mac", "mac", mac, list.filter) },
      { kernel: "phone", kernel_id: "kernel-phone", outcome: "failed", error: { code: "kernel_offline", message: "phone is offline", retryable: true } },
    ] } }
  }
  return { send, sent }
}

test("inbox list merges this machine and every other one by each kernel's rank", async () => {
  const { send, sent } = kernels()
  const listed = await runInbox({ verb: "list" }, send) as { cards: Record<string, unknown>[]; unavailable: unknown[] }
  assert.deepEqual(listed.cards.map(card => [card.machine, card.card_id, card.group]), [
    ["mac", "pay-1", "mac › Release"],
    ["mac", "ask-1", "mac › Release"],
    ["mac", "mac-urgent", "mac"],
    ["b3", "note-new", "b3 › Repo"],
    ["b3", "note-old", "b3 › Repo"],
  ])
  assert.deepEqual(listed.cards[1]!.actions, ["Approve (id yes)", "Something else (id other, with reply)"])
  assert.deepEqual(listed.cards[0]!.actions, ["Pay (the person only: it approves a payment)"])
  assert.equal(listed.cards[1]!.title, "Ship it?")
  assert.equal(listed.cards[1]!.preview, "Release 1.2 is ready")
  assert.deepEqual(listed.unavailable, [{ machine: "phone", reason: "phone is offline" }])
  assert.deepEqual((listed as unknown as { mutes: unknown[] }).mutes, [{ machine: "b3", session_id: "room-1", agent_id: "agent-1" }])
  assert.deepEqual(sent.map(entry => entry.kernel), [undefined, "all"], "this machine, then the gateway for the others")
})

test("inbox list without a relay link still lists this machine and says the others are missing", async () => {
  const { send } = kernels({ gateway: false })
  const listed = await runInbox({ verb: "list" }, send) as { cards: Record<string, unknown>[]; unavailable: { machine: string }[] }
  assert.deepEqual(listed.cards.map(card => card.card_id), ["note-new", "note-old"])
  assert.equal(listed.unavailable[0]!.machine, "other machines")
})

test("a named machine is shown under the name it gives itself", async () => {
  const { send, sent } = kernels()
  const listed = await runInbox({ verb: "list", machine: "Mac", filter: { section: "needs_you" } }, send) as { cards: Record<string, unknown>[] }
  assert.deepEqual(listed.cards.map(card => card.machine), ["Mac", "Mac", "Mac"], "named as asked")
  assert.deepEqual(sent.map(entry => entry.kernel), ["Mac"])
  const mine = await runInbox({ verb: "list", machine: "b3" }, send) as { cards: Record<string, unknown>[] }
  assert.deepEqual(mine.cards.map(card => card.card_id), ["note-new", "note-old"], "this machine by its own name is asked here")
  await runInbox({ verb: "act", cardId: "ask-1", choice: "yes", machine: "Mac" }, send)
  assert.deepEqual(sent.at(-1), { body: respond("yes"), kernel: "Mac" })
})

test("inbox act answers a decision outside any Room with the request its kernel listed", async () => {
  const request = { AnswerUserDomainInteraction: { interaction_id: "update-1", choice_id: "approve" } }
  const card: InboxCardEntry = { ...question, card: { ...question.card, card_id: "update-1", session_id: "" }, actions: [{ id: "approve", label: "Update", run: { send: { request } } }] }
  const sent: unknown[] = []
  const send: InboxSend = async (body, kernel) => {
    sent.push({ body, kernel })
    return "ListInboxCards" in body ? { InboxCards: { kernel_id: "kernel-b3", machine: "b3", entries: [card], mutes: [] } } : { Ok: body }
  }
  const done = await runInbox({ verb: "act", cardId: "update-1", choice: "Update", machine: "b3" }, send)
  assert.deepEqual(sent.at(-1), { body: request, kernel: "b3" })
  assert.deepEqual(done, { machine: "b3", card_id: "update-1", done: "Update", answer: { Ok: request } })
})

test("inbox act sends the request the card's kernel listed, to that kernel, by label or id", async () => {
  const { send, sent } = kernels()
  const done = await runInbox({ verb: "act", cardId: "ask-1", choice: "approve" }, send) as { machine: string }
  assert.equal(done.machine, "mac")
  assert.deepEqual(sent.at(-1), { body: respond("yes"), kernel: "kernel-mac" })
  await runInbox({ verb: "act", cardId: "ask-1", choice: "other", reply: "Ship on Monday" }, send)
  assert.deepEqual(sent.at(-1), { body: { RespondToInteraction: { ...respond("other").RespondToInteraction, custom_reply: "Ship on Monday" } }, kernel: "kernel-mac" })
  await runInbox({ verb: "act", cardId: "note-new", choice: "read" }, send)
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["note-new"], change: { read: { read: true } } } }, kernel: undefined })
})

test("inbox read, unread and dismiss change any card where it lives", async () => {
  const { send, sent } = kernels()
  await runInbox({ verb: "read", cardId: "note-old" }, send)
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["note-old"], change: { read: { read: true } } } }, kernel: undefined })
  await runInbox({ verb: "dismiss", cardId: " mac-urgent " }, send)
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["mac-urgent"], change: { dismiss: {} } } }, kernel: "kernel-mac" })
})

test("inbox show gives the whole card and its actions", async () => {
  const { send } = kernels()
  const shown = await runInbox({ verb: "show", cardId: "note-new" }, send) as { machine: string; group: string; card: InboxCardEntry["card"]; actions: unknown[] }
  assert.equal(shown.machine, "b3")
  assert.equal(shown.group, "b3 › Repo")
  assert.deepEqual(shown.card.body, { notice: { title: "note-new", body: "Full text", read: false, created_at_ms: 9 } })
  assert.deepEqual(shown.actions, ["Mark read (id read)", "Dismiss (id dismiss)"])
})

test("inbox refuses what the card does not take, a person-only card, a reply left out, and a card that is gone", async () => {
  const { send } = kernels()
  await assert.rejects(runInbox({ verb: "act", cardId: "note-new", choice: "approve" }, send), (error: CommandFailure) => error.code === "usage" && error.message.includes("Mark read (id read), Dismiss (id dismiss)"))
  await assert.rejects(runInbox({ verb: "act", cardId: "pay-1", choice: "Pay" }, send), (error: CommandFailure) => error.code === "kernel_access_human_only" && error.message.includes("it approves a payment"))
  await assert.rejects(runInbox({ verb: "act", cardId: "ask-1", choice: "other" }, send), (error: CommandFailure) => error.code === "usage" && error.message.includes("--reply"))
  await assert.rejects(runInbox({ verb: "act", cardId: "ask-1", choice: "Approve", reply: "only staging" }, send), (error: CommandFailure) => error.code === "usage" && error.message.includes("takes no typed answer"))
  await assert.rejects(runInbox({ verb: "read", cardId: "gone" }, send), (error: CommandFailure) => error.code === "inbox_card_not_found" && error.message.includes("phone (phone is offline)"))
})

test("inbox clear runs each listed dismiss of one group and never touches what needs the person", async () => {
  const { send, sent } = kernels()
  const cleared = await runInbox({ verb: "clear", group: "b3 › Repo" }, send)
  assert.deepEqual(cleared, { cleared: [{ machine: "b3", card_ids: ["note-new", "note-old"] }], failed: [] })
  assert.deepEqual(sent.at(-1), { body: { SetInboxCardState: { card_ids: ["note-new", "note-old"], change: { dismiss: {} } } }, kernel: undefined })
  await assert.rejects(runInbox({ verb: "clear", group: "mac › Release" }, send), (error: CommandFailure) => error.code === "usage")
  await assert.rejects(runInbox({ verb: "clear", group: "nowhere" }, send), (error: CommandFailure) => error.code === "inbox_group_not_found" && error.message.includes("mac › Release"))
})

test("an outside agent's chariox inbox reaches the kernel on its own socket, not the owner's endpoint", async () => {
  const { WebSocketServer } = await import("ws")
  const { createServer } = await import("node:http")
  const { mkdtempSync, rmSync } = await import("node:fs")
  const { tmpdir } = await import("node:os")
  const { join } = await import("node:path")
  const { runInboxCommand } = await import("./inbox-command.js")
  const answering = (calls: Record<string, unknown>[]) => (socket: import("ws").WebSocket) => socket.on("message", bytes => {
    const frame = JSON.parse(String(bytes))
    if (frame.type !== "request") return
    calls.push(frame.request)
    const reply = "ListInboxCards" in frame.request
      ? { response: { InboxCards: { kernel_id: "kernel-agent", machine: "Studio", entries: [], mutes: [] } }, error: null }
      : { response: null, error: { code: "kernel_gateway_unavailable", message: "no relay link", retryable: false } }
    socket.send(JSON.stringify({ type: "response", request_id: frame.request_id, ...reply }))
  })
  const dir = mkdtempSync(join(tmpdir(), "inbox-socket-"))
  const socketPath = join(dir, "kernel.sock")
  const viaSocket: Record<string, unknown>[] = [], viaOwnerEndpoint: Record<string, unknown>[] = []
  const http = createServer()
  const onSocket = new WebSocketServer({ server: http })
  onSocket.on("connection", answering(viaSocket))
  await new Promise<void>(resolve => http.listen(socketPath, resolve))
  const owner = new WebSocketServer({ host: "127.0.0.1", port: 0 })
  await new Promise<void>((resolve, reject) => { owner.once("listening", resolve); owner.once("error", reject) })
  owner.on("connection", answering(viaOwnerEndpoint))
  // An outside agent has its grant socket and no agent token; the owner's endpoint is the default host and port.
  const names = ["CHARIOX_KERNEL_URL", "CHARIOX_AGENT_CLI_TOKEN", "CHARIOX_KERNEL_HOST", "CHARIOX_KERNEL_PORT", "CHARIOX_DAEMON_SOCKET"] as const
  const before = { env: Object.fromEntries(names.map(name => [name, process.env[name]])), exit: process.exitCode, log: console.log }
  const printed: string[] = []
  try {
    delete process.env.CHARIOX_KERNEL_URL
    delete process.env.CHARIOX_AGENT_CLI_TOKEN
    process.env.CHARIOX_KERNEL_HOST = "127.0.0.1"
    process.env.CHARIOX_KERNEL_PORT = String((owner.address() as { port: number }).port)
    process.env.CHARIOX_DAEMON_SOCKET = socketPath
    console.log = (line: string) => { printed.push(line) }
    assert.equal(await runInboxCommand(["inbox", "list"]), true)
    assert.ok(viaSocket.some(request => "ListInboxCards" in request), "this machine is asked on the agent's socket")
    assert.deepEqual(viaOwnerEndpoint, [], "the owner's endpoint is never used")
    assert.equal((JSON.parse(printed.join("\n")) as { unavailable: { machine: string }[] }).unavailable[0]?.machine, "other machines")
  } finally {
    for (const name of names) if (before.env[name] === undefined) delete process.env[name]; else process.env[name] = before.env[name]
    process.exitCode = before.exit
    console.log = before.log
    for (const client of onSocket.clients) client.terminate()
    for (const client of owner.clients) client.terminate()
    await new Promise<void>(resolve => owner.close(() => resolve()))
    await new Promise<void>(resolve => onSocket.close(() => http.close(() => resolve())))
    rmSync(dir, { recursive: true, force: true })
  }
})

test("row 2032: inbox rowOf formats OpenCode, Codex, and Claude command approvals once and keeps differing patterns", () => {
  const machine = { machine: "round-m2", kernelId: "k1", entries: [], mutes: [] }
  const makeEntry = (card_id: string, title: string, message: string): InboxCardEntry => ({
    card: {
      card_id,
      session_id: "room-1",
      origin: { kind: "room_agent", label: "agent-1 · home-2" },
      body: { needs_you: { interaction: { kind: "permission", title, message, requested_at_ms: 1 } } },
    },
    section: "needs_you",
    group: "home-2",
    rank: [0, 0, -1],
    actions: [],
  })

  const same = rowOf({
    machine,
    entry: makeEntry(
      "oc-same",
      "OpenCode Bash approval required",
      "Approve OpenCode bash request?\n\ncommand: echo hello-row-2032\n\npatterns: echo hello-row-2032",
    ),
  })
  assert.equal(same.title, "OpenCode Bash approval required")
  assert.equal(same.preview, "echo hello-row-2032")

  const diff = rowOf({
    machine,
    entry: makeEntry(
      "oc-diff",
      "OpenCode Bash approval required",
      "Approve OpenCode bash request?\n\ncommand: echo hello-row-2032\n\npatterns: echo *",
    ),
  })
  assert.equal(diff.preview, "echo hello-row-2032 · patterns: echo *")

  const codex = rowOf({
    machine,
    entry: makeEntry(
      "codex-1",
      "Command approval required",
      "Approve command execution?\n\ngit status\n\ncwd: /srv/app\n\nreason: Check tree",
    ),
  })
  assert.equal(codex.preview, "git status · Folder: /srv/app · Check tree")
})

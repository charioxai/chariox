// An external agent answers the person's cards from a shell, through the kernel's own requests.
import assert from "node:assert/strict"
import { test } from "node:test"
import { runInteractionCommand } from "./interaction-command.js"
import { replyWith, startFakeKernel } from "./fake-unix-kernel.test-support.js"

const card = { session_id: "room-1", interaction_id: "work-blocked-1", reply_choice_id: "reply", reply_choice_description: "Send your reply; the agent continues.", title: "Allow browser access", message: "m", choices: [{ id: "dismiss", label: "Dismiss", description: "Close this card everywhere. The agent keeps waiting until you message or resume it." }, { id: "allow_browser", label: "Allow browser" }] }
const detached = { interaction_id: "app_host_1", title: "Open a link from an App", message: "m", choices: [{ id: "decline", label: "Decline" }] }
const listed = { response: { OwnerInteractionsListed: { interactions: [card, detached] } } }

async function run(argv: string[]) {
  const kernel = await startFakeKernel((socket, frame) => {
    if ("ListOwnerInteractions" in frame.request) return replyWith(socket, frame, listed)
    const respond = (frame.request as { RespondToInteraction?: { interaction_id: string; choice_id: string } }).RespondToInteraction
    const outcome = respond?.choice_id === "dismiss" ? "dismissed" : "answered"
    return replyWith(socket, frame, {
      response: {
        InteractionResponded: {
          interaction_id: respond?.interaction_id ?? "work-blocked-1",
          choice_id: respond?.choice_id ?? "allow_browser",
          outcome,
        },
      },
    })
  })
  const previous = { out: console.log, exit: process.exitCode }
  let out = ""
  let err = ""
  const write = process.stderr.write
  console.log = (line: string) => { out += line }
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    await runInteractionCommand([...argv, "--socket", kernel.path])
    return { out, err, exit: process.exitCode as number | undefined, requests: kernel.frames.map(frame => frame.request) }
  } finally {
    console.log = previous.out
    process.stderr.write = write
    process.exitCode = previous.exit
    await kernel.close()
  }
}

test("interaction list prints the owner's open cards", async () => {
  const result = await run(["interaction", "list"])
  assert.deepEqual(result.requests, [{ ListOwnerInteractions: {} }])
  assert.deepEqual(JSON.parse(result.out), [card, detached])
})

test("interaction answer finds the card's Room and answers it", async () => {
  const result = await run(["interaction", "answer", "work-blocked-1", "allow_browser"])
  assert.deepEqual(result.requests, [
    { ListOwnerInteractions: {} },
    { RespondToInteraction: { session_id: "room-1", interaction_id: "work-blocked-1", choice_id: "allow_browser" } },
  ])
  assert.deepEqual(JSON.parse(result.out), { interaction_id: "work-blocked-1", choice_id: "allow_browser", status: "answered" })
  const reply = await run(["interaction", "answer", "work-blocked-1", "reply", "--reply", "go on"])
  assert.match(reply.err, /Send your reply; the agent continues/)
  assert.deepEqual(reply.requests[1], { RespondToInteraction: { session_id: "room-1", interaction_id: "work-blocked-1", choice_id: "reply", custom_reply: "go on" } })
})

test("interaction answer settles a card outside any Room with its own request", async () => {
  const result = await run(["interaction", "answer", "app_host_1", "decline"])
  assert.deepEqual(result.requests, [
    { ListOwnerInteractions: {} },
    { AnswerUserDomainInteraction: { interaction_id: "app_host_1", choice_id: "decline" } },
  ])
  assert.deepEqual(JSON.parse(result.out), { interaction_id: "app_host_1", choice_id: "decline", status: "answered" })
})

test("interaction answer names a card that is not open and sends no answer", async () => {
  const result = await run(["interaction", "answer", "gone-1", "allow"])
  assert.deepEqual(result.requests, [{ ListOwnerInteractions: {} }])
  assert.match(result.err, /no open card gone-1/)
  assert.ok(result.exit)
})

test("interaction answer reports dismissed and agent_waiting when Dismiss only hides a waiting card", async () => {
  const result = await run(["interaction", "answer", "work-blocked-1", "dismiss"])
  assert.match(result.err, /Dismiss\. Close this card everywhere\. The agent keeps waiting/)
  assert.deepEqual(result.requests[1], { RespondToInteraction: { session_id: "room-1", interaction_id: "work-blocked-1", choice_id: "dismiss" } })
  assert.deepEqual(JSON.parse(result.out), {
    interaction_id: "work-blocked-1",
    choice_id: "dismiss",
    status: "dismissed",
    agent_waiting: true,
  })
})

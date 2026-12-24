// The owner, or an agent acting for them, acquires and releases a machine from a shell, through the
// kernel's own acquisition request: the same options, choices and refusals as chariox.machines.*.
import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { test } from "node:test"
import { runMachineCommand } from "./machine-command.js"
import { replyWith, startFakeKernel, type FakeKernelFrame } from "./fake-unix-kernel.test-support.js"
import type { WebSocket } from "ws"

const machine = { kind: "machine", allocation_ref: "alloc-1", revision: 1, state: "creating", available_actions: [], kernel_target: null, access_state: "pending", access_reason: null }
const rented = { allocation: machine, option: { class_id: "agent-small", region: "fsn1", available: true }, estimate: { kind: "unknown", reason: "x" } }
const shortHash = (input: string) => createHash("sha256").update(input).digest("hex").slice(0, 16)
const taggedRequestCard = (requestId: string, suffix: string, message = "Acquire agent-small in fsn1?") => ({
  session_id: undefined,
  interaction_id: `machine-acquisition-r${shortHash(`request\0${requestId}`)}-${suffix}`,
  title: "An agent asks for a machine and gave no purpose.",
  message,
  choices: [{ id: "approve", label: "Approve" }],
})
const taggedAnonymousCard = (classId: string, region: string | undefined, suffix: string, message = `Acquire ${classId}?`) => ({
  session_id: undefined,
  interaction_id: `machine-acquisition-a${shortHash(`anonymous\0${classId}\0${region ?? ""}`)}-${suffix}`,
  title: "An agent asks for a machine and gave no purpose.",
  message,
  choices: [{ id: "approve", label: "Approve" }],
})
const card = taggedAnonymousCard("agent-small", undefined, "abc")

type Handler = (socket: WebSocket, frame: FakeKernelFrame) => void

async function run(argv: string[], handler: Handler) {
  const kernel = await startFakeKernel((socket, frame) => handler(socket, frame))
  const previous = { out: console.log, error: console.error, exit: process.exitCode }
  let out = ""
  let err = ""
  const write = process.stderr.write
  console.log = (line: string) => { out += line }
  console.error = (line: string) => { err += line }
  process.stderr.write = ((chunk: string) => { err += chunk; return true }) as typeof process.stderr.write
  try {
    await runMachineCommand([...argv, "--socket", kernel.path])
    return { out, err, exit: process.exitCode as number | undefined, requests: kernel.frames.map(frame => frame.request) }
  } finally {
    console.log = previous.out
    console.error = previous.error
    process.stderr.write = write
    process.exitCode = previous.exit
    await kernel.close()
  }
}

const answer = (result: unknown): Handler => (socket, frame) => replyWith(socket, frame, { response: { MachineAcquisition: { result } } })

test("machine options asks for the options and prints them", async () => {
  const options = { options: [{ class_id: "agent-small", region: "fsn1", available: true }], default: null }
  const result = await run(["machine", "options"], answer(options))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "options" } }])
  assert.deepEqual(JSON.parse(result.out), options)
})

test("machine acquire sends the class, region and request id and prints the allocation", async () => {
  const result = await run(["machine", "acquire", "agent-small", "--region", "fsn1", "--request-id", "try-1"], answer(rented))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "acquire", class_id: "agent-small", region: "fsn1", request_id: "try-1" } }])
  assert.equal(JSON.parse(result.out).allocation.allocation_ref, "alloc-1")
  assert.equal(result.exit, undefined)
})

test("machine acquire without a region or request id leaves them to the kernel", async () => {
  const result = await run(["machine", "acquire", "agent-small"], answer(rented))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "acquire", class_id: "agent-small" } }])
})

test("machine acquire copies only the logins --logins names", async () => {
  const result = await run(["machine", "acquire", "agent-small", "--logins", "codex/work, claude/default"], answer(rented))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "acquire", class_id: "agent-small", logins: [{ provider: "codex", account_profile: "work" }, { provider: "claude", account_profile: "default" }] } }])
  for (const wrong of ["all", "codex/", "codex/work/extra", "codex/work,"]) {
    const refused = await run(["machine", "acquire", "agent-small", "--logins", wrong], answer(rented))
    assert.deepEqual(refused.requests, [], `${wrong} rents nothing`)
  }
})

test("machine acquire says it waits for the owner's card, then prints the allocation", async () => {
  let rentFrame: FakeKernelFrame | undefined
  const result = await run(["machine", "acquire", "agent-small"], (socket, frame) => {
    if ("ListOwnerInteractions" in frame.request) {
      replyWith(socket, frame, { response: { OwnerInteractionsListed: { interactions: [card] } } })
      // The owner answers once the CLI has shown the card.
      setTimeout(() => rentFrame && replyWith(socket, rentFrame, { response: { MachineAcquisition: { result: rented } } }), 100)
    } else rentFrame = frame
  })
  assert.ok(result.err.includes(`Waiting for the owner to approve this machine (card ${card.interaction_id})`), result.err)
  assert.equal(JSON.parse(result.out).allocation.allocation_ref, "alloc-1")
})

test("machine status and release name the allocation", async () => {
  const status = await run(["machine", "status", "alloc-1"], answer(machine))
  assert.deepEqual(status.requests, [{ MachineAcquisition: { action: "status", allocation_ref: "alloc-1" } }])
  const byRequest = await run(["machine", "status", "--request-id", "try-1"], answer({ request_id: "try-1", status: "unknown", message: "No record" }))
  assert.deepEqual(byRequest.requests, [{ MachineAcquisition: { action: "status", request_id: "try-1" } }])
  assert.equal(JSON.parse(byRequest.out).status, "unknown")
  const both = await run(["machine", "status", "alloc-1", "--request-id", "try-1"], answer({}))
  assert.equal(both.exit, 2)
  assert.deepEqual(both.requests, [])
  const release = await run(["machine", "release", "alloc-1"], answer({ ...machine, state: "deleting" }))
  assert.deepEqual(release.requests, [{ MachineAcquisition: { action: "release", allocation_ref: "alloc-1" } }])
  assert.equal(JSON.parse(release.out).state, "deleting")
})

test("a refusal prints its plain sentence and a refused denial exits 3", async () => {
  const refused = (code: string, message: string): Handler => (socket, frame) => replyWith(socket, frame, { error: { code, message, retryable: false } })
  const stock = await run(["machine", "acquire", "agent-small", "--region", "fsn1"], refused("capacity_unavailable", "agent-small in fsn1 is out of stock. In stock now: agent-small in hel1."))
  assert.match(stock.err, /agent-small in fsn1 is out of stock\. In stock now: agent-small in hel1\./)
  assert.equal(stock.exit, 1)
  const denied = await run(["machine", "acquire", "agent-small"], refused("acquisition_denied", "The owner denied this request, so it was not sent to the service"))
  assert.equal(denied.exit, 3)
})

test("machine needs a known verb and a class", async () => {
  const none = await run(["machine"], answer({}))
  assert.equal(none.exit, 2)
  const noClass = await run(["machine", "acquire"], answer({}))
  assert.equal(noClass.exit, 2)
  assert.deepEqual(noClass.requests, [])
})

const reading = { limits: { account: { machines_at_once: 4, spend_per_day_micros: 10_000_000, currency: "EUR", version: 1 }, no_ask: { enabled: true, spend_per_day_micros: 15_000_000, effective_spend_per_day_micros: 10_000_000, clamped: true } } }

test("machine options sends the search filters that were named", async () => {
  const result = await run(["machine", "options", "--query", "gpu north", "--arch", "arm64", "--min-vcpu", "8", "--min-ram-gb", "32", "--max-rate", "0.05"], answer({ options: [], default: null }))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "options", query: "gpu north", architecture: "arm64", min_vcpu: 8, min_ram_gb: 32, max_rate_per_minute_micros: 50_000 } }])
  const malformed = await run(["machine", "options", "--min-vcpu", "many"], answer({ options: [], default: null }))
  assert.deepEqual(malformed.requests, [])
  assert.notEqual(malformed.exit, undefined)
})

test("machine limits reads the account's limits and the no-ask limits", async () => {
  const result = await run(["machine", "limits"], answer(reading))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "limits" } }])
  assert.deepEqual(JSON.parse(result.out), reading)
})

test("machine limits with a change sends the named changes, in millionths for spend", async () => {
  const account = await run(["machine", "limits", "--machines", "3", "--spend", "7.5"], answer(reading))
  assert.deepEqual(account.requests, [{ MachineAcquisition: { action: "set_limits", scope: "account", machines_at_once: 3, spend_per_day_micros: 7_500_000 } }])
  const budget = await run(["machine", "limits", "--scope", "no-ask", "--spend", "20"], answer(reading))
  assert.deepEqual(budget.requests, [{ MachineAcquisition: { action: "set_limits", scope: "no_ask", spend_per_day_micros: 20_000_000 } }])
})

test("machine limits refuses an empty or malformed change before the kernel is asked", async () => {
  for (const argv of [["--scope", "account"], ["--machines", "0"], ["--machines", "two"], ["--spend", "-1"], ["--spend", "1.2345678"], ["--scope", "all", "--machines", "2"], ["--scope", "no-ask", "--machines", "2"], ["--scope", "no-ask", "--machines", "2", "--spend", "5"], ["--classes", "small"]]) {
    const result = await run(["machine", "limits", ...argv], answer(reading))
    assert.deepEqual(result.requests, [], argv.join(" "))
    assert.notEqual(result.exit, undefined, argv.join(" "))
  }
})

test("machine limits reports the exact owner step without polling for a new card", async () => {
  const step = "/sudo raise account limits to 15 EUR a day"
  const result = await run(["machine", "limits", "--spend", "15"], (socket, frame) => {
    replyWith(socket, frame, { error: { code: "owner_action_required", message: `The person must name this change: ${step}`, retryable: false } })
  })
  assert.ok(result.exit && result.exit > 0)
  assert.equal(result.out, "")
  assert.ok(result.err.includes(step))
  assert.doesNotMatch(result.err, /Waiting for the owner to approve/)
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "set_limits", scope: "account", spend_per_day_micros: 15_000_000 } }])
})

test("machine status without an allocation ref asks for the owner's allocations with no allocation_ref and prints them", async () => {
  const listed = { kind: "machines", machines: [{ allocation_ref: "alloc-1", name: "Cloud 1", state: "ready", revision: 1, since: "2026-11-26T00:00:00Z", kernel_id: null, machine_id: null, available_actions: ["delete"], class_id: "agent-small", region: "fsn1", created_at: "2026-11-26T00:00:00Z", billed_cost: { amount_micros: 120_000, currency: "EUR", measurement: "provider", final: false } }], saved_states: [] }
  const result = await run(["machine", "status"], answer(listed))
  assert.deepEqual(result.requests, [{ MachineAcquisition: { action: "status" } }])
  const parsed = JSON.parse(result.out)
  assert.equal(parsed.machines[0].class_id, "agent-small")
  assert.deepEqual(parsed.machines[0].billed_cost, { amount_micros: 120_000, currency: "EUR", measurement: "provider", final: false })
})

test("machine status preserves billed_cost for both running and released allocations", async () => {
  const runningCost = { amount_micros: 120_000, currency: "EUR", measurement: "provider", final: false }
  const finalCost = { amount_micros: 345_000, currency: "EUR", measurement: "provider", final: true }
  const running = await run(["machine", "status", "alloc-1"], answer({ ...machine, state: "ready", billed_cost: runningCost }))
  assert.deepEqual(JSON.parse(running.out).billed_cost, runningCost)
  const released = await run(["machine", "status", "alloc-1"], answer({ ...machine, state: "deleted", billed_cost: finalCost }))
  assert.equal(JSON.parse(released.out).state, "deleted")
  assert.deepEqual(JSON.parse(released.out).billed_cost, finalCost)
})

test("concurrent machine acquire calls with distinct request ids print each call's own card id", async () => {
  const cards = [
    taggedRequestCard("req-1", "1111"),
    taggedRequestCard("req-2", "2222"),
    taggedRequestCard("req-3", "3333"),
  ]
  for (const [index, requestId] of ["req-1", "req-2", "req-3"].entries()) {
    let rentFrame: FakeKernelFrame | undefined
    const result = await run(["machine", "acquire", "agent-small", "--request-id", requestId], (socket, frame) => {
      if ("ListOwnerInteractions" in frame.request) {
        replyWith(socket, frame, { response: { OwnerInteractionsListed: { interactions: cards } } })
        setTimeout(() => rentFrame && replyWith(socket, rentFrame, { response: { MachineAcquisition: { result: rented } } }), 50)
      } else rentFrame = frame
    })
    const expectedCard = cards[index]!
    assert.ok(result.err.includes(`(card ${expectedCard.interaction_id})`), `expected ${expectedCard.interaction_id}, got: ${result.err}`)
    for (const [otherIndex, otherCard] of cards.entries()) {
      if (otherIndex !== index) {
        assert.ok(!result.err.includes(otherCard.interaction_id), `printed another call's card ${otherCard.interaction_id}: ${result.err}`)
      }
    }
  }
})

test("machine acquire ignores another concurrent call's tagged card until its own card appears", async () => {
  const otherCard = taggedRequestCard("req-1", "1111")
  const ownCard = taggedRequestCard("req-2", "2222")
  let rentFrame: FakeKernelFrame | undefined
  let polls = 0
  let fallback: NodeJS.Timeout | undefined
  const result = await run(["machine", "acquire", "agent-small", "--request-id", "req-2"], (socket, frame) => {
    if ("ListOwnerInteractions" in frame.request) {
      polls += 1
      const interactions = polls === 1 ? [otherCard] : [otherCard, ownCard]
      replyWith(socket, frame, { response: { OwnerInteractionsListed: { interactions } } })
      if (polls === 1) {
        fallback = setTimeout(() => rentFrame && replyWith(socket, rentFrame, { response: { MachineAcquisition: { result: rented } } }), 3500)
      } else if (polls >= 2) {
        clearTimeout(fallback)
        setTimeout(() => rentFrame && replyWith(socket, rentFrame, { response: { MachineAcquisition: { result: rented } } }), 50)
      }
    } else rentFrame = frame
  })
  clearTimeout(fallback)
  assert.ok(polls >= 2, `expected at least 2 polls, got ${polls}`)
  assert.ok(result.err.includes(`(card ${ownCard.interaction_id})`), `expected ${ownCard.interaction_id}, got: ${result.err}`)
  assert.ok(!result.err.includes(otherCard.interaction_id), `printed other card ${otherCard.interaction_id}: ${result.err}`)
})

test("machine acquire without request id ignores other classes and explicit-request cards", async () => {
  const explicitSameClass = taggedRequestCard("req-explicit", "aaaa", "Acquire agent-medium?")
  const anonOtherClass = taggedAnonymousCard("agent-small", undefined, "bbbb", "Acquire agent-small?")
  const anonOwnClass = taggedAnonymousCard("agent-medium", undefined, "cccc", "Acquire agent-medium?")
  let rentFrame: FakeKernelFrame | undefined
  const result = await run(["machine", "acquire", "agent-medium"], (socket, frame) => {
    if ("ListOwnerInteractions" in frame.request) {
      replyWith(socket, frame, {
        response: { OwnerInteractionsListed: { interactions: [explicitSameClass, anonOtherClass, anonOwnClass] } },
      })
      setTimeout(() => rentFrame && replyWith(socket, rentFrame, { response: { MachineAcquisition: { result: rented } } }), 50)
    } else rentFrame = frame
  })
  assert.ok(result.err.includes(`(card ${anonOwnClass.interaction_id})`), `expected ${anonOwnClass.interaction_id}, got: ${result.err}`)
  assert.ok(!result.err.includes(explicitSameClass.interaction_id), result.err)
  assert.ok(!result.err.includes(anonOtherClass.interaction_id), result.err)
})

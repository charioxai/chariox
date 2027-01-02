// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { recordedSessionStateReply } from "../kernel-wire/recorded-kernel-wire.fixture.js"
import { readRoomSnapshot } from "./room-state.js"

const GIB = 2 ** 30
const process = (pid: number, agent: string, state: Record<string, unknown>) => ({ process_id: `p-${pid}`, owner: { kind: "agent", id: agent }, pid, command: "sh", resident_set_bytes: 1, cpu_millis: 0, age_ms: 0, sampled_at_ms: 0, state })
const sessionStateWithProcesses = (session: Record<string, unknown>, processes: unknown[]) => {
  const reply = recordedSessionStateReply({ session, agent_activity: {} })
  reply.SessionState.processes = processes
  return reply
}

test("OF-22 paused commands follow the kernel's line position rather than PID order", () => {
  const snapshot = readRoomSnapshot(sessionStateWithProcesses(
    { id: "room", agents: [{ id: "a" }] },
    [
      process(11, "a", { kind: "paused", reason: "memory", position: 2, command_line: "second" }),
      process(12, "a", { kind: "paused", reason: "memory", position: 1, command_line: "first" }),
    ],
  ), "room")
  assert.deepEqual(snapshot.agents[0]!.banners.map(row => row.processId), ["p-12", "p-11"])
})

test("OF-22/23 the queued stripe keeps the kernel's VM entitlement and estimate, and names the command first", () => {
  const held = process(12, "a", { kind: "held", reason: "memory", position: 2, need_bytes: 6 * GIB, free_bytes: GIB, command_line: "cargo build --release" })
  const estimate = { amount_micros: 40_000, currency: "USD", kind: "estimate", memory_mib: 16384, minutes: 30 }
  const read = (remote: boolean) => readRoomSnapshot(sessionStateWithProcesses(
    { id: "room", agents: [{ id: "a" }] },
    [{ ...held, remote_available: remote, estimate }],
  ), "room").agents[0]!.banners[0]! as unknown as Record<string, unknown>
  const row = read(true)
  assert.equal(row.text, "cargo build --release · waiting for memory, 2nd in line")
  assert.equal(row.remoteAvailable, true)
  assert.deepEqual(row.estimate, estimate)
  assert.equal(read(false).estimate, undefined, "signed out: no price, even if a stale estimate remains")
  assert.equal(read(false).remoteAvailable, undefined)
})

test("OF-04 an agent's commands waiting for room read as Queued stripes in line order, first in its stack", () => {
  const snapshot = readRoomSnapshot(sessionStateWithProcesses(
    { id: "room", agents: [{ id: "a" }, { id: "b" }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "Next" }] } } },
    [
      process(10, "a", { kind: "running" }),
      process(11, "a", { kind: "paused", reason: "memory", command_line: "pnpm test" }),
      process(12, "a", { kind: "held", reason: "memory", position: 2, need_bytes: 6 * GIB, free_bytes: GIB, command_line: "cargo build --release" }),
      process(13, "b", { kind: "held", reason: "memory", position: 1, need_bytes: 9 * GIB, free_bytes: 2 * GIB, command_line: "make" }),
      process(14, "a", { kind: "held", reason: "disk", position: 1, need_bytes: 15 * GIB, free_bytes: 0, command_line: "docker build ." }),
    ],
  ), "room")
  const [a, b] = snapshot.agents
  assert.deepEqual(a!.banners.map(banner => [banner.label, banner.text]), [
    ["Queued", "docker build . · waiting for disk space, needs 15 GB"],
    ["Queued", "cargo build --release · waiting for memory, 2nd in line"],
    ["Queued", "pnpm test · paused at the memory limit"],
    ["Queued", "Next"],
  ])
  assert.deepEqual(b!.banners, [{ id: "job:p-13", label: "Queued", text: "make · waiting for memory, needs 9 GB", processId: "p-13", need: "Needs about 9 GB; 2 GB free" }])
})

test("a message behind a failed turn on another machine says that it waits for the person", () => {
  const read = (agent: Record<string, unknown>, activity: Record<string, unknown>, prompts: Record<string, unknown> = {}, work: Record<string, unknown> | null = null) => readRoomSnapshot(recordedSessionStateReply({
    session: { id: "room", agents: [{ id: "a", ...agent }], prompt_states: { a: { queued_prompts: [{ id: "q", prompt: "Next" }], ...prompts } }, agent_work: work ? [{ work_id: "t", agent_id: "a", state: "blocked", ...work }] : [] },
    agent_activity: { a: activity },
  }), "room").agents[0]!.banners[0]!.launchWait
  const remote = { remote_execution: { worker_kernel_id: "k" } }
  const failed = { status: "error", error: true }
  assert.equal(read(remote, failed), "Waiting for your next message")
  assert.equal(read(remote, { status: "idle" }), undefined, "nothing failed")
  assert.equal(read(remote, failed, { active_prompt: { id: "p" } }), undefined, "a turn is active")
  assert.equal(read({}, failed), undefined, "only an agent on another machine")
  assert.equal(read(remote, failed, { queued_prompts: [{ id: "q", prompt: "Next", launch_wait: "Waiting for the other machine" }] }), "Waiting for the other machine")
  // The next message replaces the refused turn, but not work with a goal, open work or a question.
  assert.equal(read(remote, failed, {}, {}), "Waiting for your next message", "a refused turn")
  assert.equal(read(remote, failed, {}, { owner_action: "question" }), "Waiting for an answer")
  assert.equal(read(remote, failed, {}, { goal: { id: "g", objective: "Ship it" } }), "Waiting for Resume or Cancel")
  assert.equal(read(remote, failed, {}, { obligations: [{ status: "open" }] }), "Waiting for Resume or Cancel")
  assert.equal(read(remote, failed, {}, { obligations: [{ status: "settled" }] }), "Waiting for your next message")
  assert.equal(read(remote, failed, {}, { agent_id: "b", owner_action: "question" }), "Waiting for your next message", "another agent's work")
})

test("notification stripes follow the target agent and keep the kernel's enabled state", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }, { id: "b" }], agent_triggers: [
    { id: "notification", agent_id: "a", enabled: false, source: { kind: "notification", display_name: "Release pipeline" } },
    { id: "other", agent_id: "b", enabled: true, source: { kind: "notification", display_name: "Issue opened" } },
  ] }, agent_activity: {} }), "room")
  assert.deepEqual(snapshot.agents[0]!.banners, [{ id: "trigger:notification", label: "Notification", text: "Release pipeline", triggerId: "notification", triggerEnabled: false }])
  assert.equal(snapshot.agents[1]!.banners[0]!.text, "Issue opened")
})

test("the trigger the kernel keeps for a workflow's responsible agent is not a stripe the person sees", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "own", agent_id: "a", enabled: true, source: { kind: "notification", display_name: "Release pipeline" } },
    { id: "kept", agent_id: "a", enabled: true, responsible_for: { kernel_id: "k", room_id: "room", workflow_id: "wf" }, source: { kind: "notification", display_name: "release-pipeline-run" } },
  ] }, agent_activity: {} }), "room")
  assert.deepEqual(snapshot.agents[0]!.banners.map(banner => banner.text), ["Release pipeline"])
})

test("notification source availability follows the kernel without detaching or disabling the trigger", () => {
  const read = (sourceAvailable: boolean, enabled = true) => readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "notification", agent_id: "a", enabled, source: { kind: "notification", display_name: "Release pipeline", source_available: sourceAvailable } },
  ] }, agent_activity: {} }), "room").agents[0]!.banners[0]!
  assert.equal(Object.hasOwn(read(true), "notificationOffline"), false)
  assert.deepEqual(read(false), { id: "trigger:notification", label: "Notification", text: "Release pipeline", triggerId: "notification", triggerEnabled: true, notificationOffline: true })
  assert.equal(Object.hasOwn(read(true), "notificationOffline"), false, "the same source can recover")
  assert.equal(Object.hasOwn(read(false, false), "notificationOffline"), false, "a disabled trigger stays off")
})

test("row 2000: an HTTP trigger's row carries its address to copy and says that it is new", () => {
  const read = (trigger: Record<string, unknown>) => readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "http", agent_id: "a", enabled: true, fired: 0, coalesced: 0, ...trigger },
  ] }, agent_activity: {} }), "room").agents[0]!.banners[0]!
  const source = { kind: "http", ingress_id: "made-up-key", port: 32123, route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "async" }
  const row = read({ source, last_error: "This address is new." })
  assert.equal(row.address, "http://127.0.0.1:32123/made-up-key/")
  assert.equal(row.notice, "This address is new.")
  assert.doesNotMatch(row.text, /made-up-key/, "the key is not on the screen")
  assert.deepEqual([read({ source: { ...source, port: 0 } }).address, read({ source, last_error: null }).notice], [undefined, undefined])
})

test("HTTP status remains; schedule updates have no automatic agent-pane row", () => {
  const snapshot = readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "http", agent_id: "a", enabled: true, fired: 3, coalesced: 0, source: { kind: "http", route: "/hooks/build", methods: ["POST"], parser: { kind: "json" }, mode: "sync" } },
    { id: "cron", agent_id: "a", enabled: true, fired: 1, coalesced: 2, source: { kind: "schedule", trigger: { kind: "cron", expression: "0 30 9 * * 1-5", timezone: "Europe/Berlin" }, repeat: "every", overlap_policy: "skip", max_runs: 100, next_run_at_ms: 5_000 } },
    { id: "done", agent_id: "a", enabled: true, fired: 2, coalesced: 0, source: { kind: "schedule", trigger: { kind: "interval", every_seconds: 60 }, repeat: "every", overlap_policy: "queue", max_runs: 2, next_run_at_ms: 9_000 } },
    { id: "off", agent_id: "a", enabled: false, fired: 0, coalesced: 0, source: { kind: "schedule", trigger: { kind: "interval", every_seconds: 900 }, repeat: "every", overlap_policy: "skip", next_run_at_ms: 9_000 } },
  ] }, agent_activity: {} }), "room")
  assert.deepEqual(snapshot.agents[0]!.banners, [
    { id: "trigger:http", triggerId: "http", triggerEnabled: true, label: "HTTP", text: "POST /hooks/build", counts: "3 fired" },
  ])
})

test("OF-33 a waiting command's stripe says when the kernel began holding it", () => {
  const read = (state: Record<string, unknown>) => readRoomSnapshot(sessionStateWithProcesses({ id: "room", agents: [{ id: "a" }] }, [process(12, "a", state)]), "room").agents[0]!.banners[0]!
  assert.equal(read({ kind: "held", reason: "memory", position: 1, need_bytes: GIB, free_bytes: 0, command_line: "make", since_ms: 1_700_000_000_000 }).waitingSinceMs, 1_700_000_000_000)
  assert.equal(read({ kind: "paused", reason: "memory", command_line: "make" }).waitingSinceMs, undefined, "a command the kernel did not time says nothing")
})

test("a waiting request of an HTTP trigger reads as the request, a person's own words stay", () => {
  const prompt = "Answer guests.\n\n<chariox-trigger-input kind=\"http\">\n{\"input\":{\"prompt\":\"A room\\nfor two\"}}\n</chariox-trigger-input>"
  const snapshot = readRoomSnapshot(recordedSessionStateReply({
    session: { id: "room", agents: [{ id: "a" }], prompt_states: { a: { queued_prompts: [{ id: "q1", prompt, prompt_origin: "http" }, { id: "q2", prompt, prompt_origin: "chariox" }] } } },
    agent_activity: {},
  }), "room")
  assert.deepEqual(snapshot.agents[0]!.banners.map(banner => banner.text), ["A room\nfor two", prompt])
})

test("row 1997: an address carries what its visitors' agents may use only when the machine offers it, and only true is on", () => {
  const read = (visitorAccess: unknown) => readRoomSnapshot(recordedSessionStateReply({ session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "http", agent_id: "a", enabled: true, source: { kind: "http", route: "/", methods: ["GET"], ...(visitorAccess === undefined ? {} : { visitor_access: visitorAccess }) } },
  ] }, agent_activity: {} }), "room").agents[0]!.banners[0]!
  for (const none of [undefined, null, {}, [], "all", { not_known_here: true }]) assert.equal(Object.hasOwn(read(none), "visitorAccess"), false, JSON.stringify(none))
  assert.deepEqual(read({ browser: "true", change_files: true, apps: false, vault: 1, not_known_here: true }).visitorAccess, { change_files: true, apps: false, browser: false, vault: false })
})

test("an HTTP trigger names its public address, closed unless the machine says open", () => {
  const read = (trigger: Record<string, unknown>) => readRoomSnapshot({ SessionState: { session: { id: "room", agents: [{ id: "a" }], agent_triggers: [
    { id: "http", agent_id: "a", enabled: true, source: { kind: "http", route: "/", methods: ["GET"], visitor_access: { apps: false } }, ...trigger },
  ] }, agent_activity: {} } }, "room").agents[0]!.banners[0]!.publicAddress
  const url = "https://cloud.example/agent-triggers/desk/"
  assert.deepEqual(read({}), { open: false })
  assert.deepEqual(read({ open_to_everybody: true, public_url: url }), { open: true, url })
  assert.deepEqual(read({ open_to_everybody: "yes", public_url: "javascript:alert(1)" }), { open: false })
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const ready = { state: "ready", protocol: 1100 } as const
const settle = (ms = 30) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
type Shell = Awaited<ReturnType<typeof mount>>

const sampleSessions = () => [
  {
    id: "room-a",
    alias: "Build",
    agents: [{ id: "a1", alias: "builder" }],
    agent_triggers: [
      { id: "t-local", agent_id: "a1", enabled: true, source: { kind: "http", route: "/", methods: ["GET", "POST"], port: 32001, ingress_id: "secret-1" } },
      { id: "t-closed", agent_id: "a1", enabled: false, open_to_everybody: false, public_url: "https://chariox.example/agent-triggers/d1/", source: { kind: "http", route: "/ci", methods: ["POST"], port: 32002, ingress_id: "secret-2" } },
    ],
  },
  {
    id: "room-b",
    alias: "Ops",
    agents: [{ id: "a2", alias: "triage" }],
    agent_triggers: [
      { id: "t-public", agent_id: "a2", enabled: true, open_to_everybody: true, public_url: "https://chariox.example/agent-triggers/d2/", source: { kind: "http", route: "/hook", methods: ["POST"], port: 32003, ingress_id: "secret-3" } },
      { id: "t-sched", agent_id: "a2", enabled: true, source: { kind: "schedule", trigger: { kind: "cron", expression: "* * * * *" } } },
    ],
  },
]

const addressRows = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>("[data-kernel-address]")].map(row => ({
  id: row.dataset.kernelAddress,
  title: row.querySelector(".kernel-choice-name > span")?.textContent ?? "",
  detail: row.querySelector(".kernel-choice-name > small")?.textContent ?? "",
  on: row.querySelector("button[role='switch']")?.getAttribute("aria-checked"),
  label: row.querySelector("button[role='switch']")?.textContent ?? "",
}))

async function openAddresses(t: Parameters<typeof mount>[0], sessions: Record<string, unknown>[] = sampleSessions()) {
  const shell = await mount(t, { beforeStart: ({ kernel }) => { kernel.listedSessions = sessions } })
  await act(async () => { shell.kernel.setStatus(ready) })
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='addresses']")
  await settle()
  return shell
}

test("Row 1998: Settings > Addresses lists every HTTP address on the machine with agent, Room, on/off and audience", async t => {
  const shell = await openAddresses(t)
  assert.equal(shell.doc.querySelector("[data-settings-section='addresses']")?.textContent, "Addresses")
  assert.deepEqual(addressRows(shell), [
    { id: "t-local", title: "builder · Build", detail: "GET and POST / · This computer only", on: "true", label: "On" },
    { id: "t-closed", title: "builder · Build", detail: "POST /ci · This computer only", on: "false", label: "Off" },
    { id: "t-public", title: "triage · Ops", detail: "POST /hook · Everybody", on: "true", label: "On" },
  ])
  assert.ok(!(shell.doc.body.textContent ?? "").includes("secret-"), "address keys must never appear in the Addresses list")
})

test("Row 1998: toggling an address updates immediately via UpdateAgentTrigger and rolls back with reason on refusal", async t => {
  const shell = await openAddresses(t)
  await shell.click("[data-address-toggle='t-local']")
  await settle()
  assert.deepEqual(
    shell.kernel.requests.filter(request => "UpdateAgentTrigger" in request),
    [{ UpdateAgentTrigger: { session_id: "room-a", trigger_id: "t-local", enabled: false } }],
  )
  assert.equal(shell.doc.querySelector("[data-address-toggle='t-local']")?.getAttribute("aria-checked"), "false")

  shell.kernel.addressUpdateRefusal = "Only the agent's owner can change this address."
  await shell.click("[data-address-toggle='t-local']")
  await settle()
  assert.equal(shell.doc.querySelector("[data-address-toggle='t-local']")?.getAttribute("aria-checked"), "false", "refused toggle rolls back")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t turn on builder’s address/)
})

test("Row 1998: empty machine shows one plain sentence, reopening keeps remembered rows, and an in-flight mount refresh never clobbers a toggle", async t => {
  const emptyShell = await openAddresses(t, [])
  assert.equal(emptyShell.doc.querySelector("[data-addresses-empty]")?.textContent, "No addresses on this machine yet.")

  const shell = await openAddresses(t)
  await shell.click("[data-settings-section='appearance']")
  await settle()

  // Stall the mount refresh of ListSessions, toggle while it is in flight, then release the stale snapshot.
  let releaseRefresh!: () => void
  const staleSnapshot = structuredClone(shell.kernel.listedSessions)
  shell.kernel.listSessionsGate = new Promise<void>(resolve => {
    releaseRefresh = () => {
      shell.kernel.listedSessions = staleSnapshot
      resolve()
    }
  })
  await shell.click("[data-settings-section='addresses']")
  // Synchronous check before any new network round-trip settles: remembered rows must already be visible.
  assert.equal(addressRows(shell).length, 3, "remembered rows render immediately without flashing empty")
  await shell.click("[data-address-toggle='t-local']")
  await settle()
  assert.equal(shell.doc.querySelector("[data-address-toggle='t-local']")?.getAttribute("aria-checked"), "false")

  // Now the pre-toggle ListSessions response returns with enabled: true; it must not overwrite the confirmed toggle.
  releaseRefresh()
  await settle()
  assert.equal(shell.doc.querySelector("[data-address-toggle='t-local']")?.getAttribute("aria-checked"), "false", "stale mount refresh must not overwrite confirmed toggle")
})

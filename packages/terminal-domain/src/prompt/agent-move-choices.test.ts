// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelItem, KernelsState } from "../navigator/kernels-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { agentMoveChoices, cancelMoveChoice, retryMoveChoice } from "./agent-move-choices.js"
import type { AgentMove } from "./prompt-service.js"

const item = (id: string, name: string, presence: KernelItem["presence"] = "online"): KernelItem => ({ id: id as KernelId, name, machineName: null, issuer: "cloud" as KernelItem["issuer"], presence, machinePresence: "unknown", lastSeenAt: null, heartbeatAt: null, heardAt: null, failedSince: null, failedAttempts: 0, droppedAt: null, connectivity: presence === "offline" ? { state: "offline" } : { state: "connected", protocol: 966 }, link: presence === "offline" ? null : { state: "ready", protocol: 634 } })
const kernels: KernelsState = { order: ["home", "b3", "off"] as KernelId[], byId: { home: item("home", "Mac"), b3: item("b3", "b3"), off: item("off", "b4", "offline") } }
const base = { kernels, homeKernelId: "home" as KernelId, homeName: "Mac", executesOn: null, provider: "codex", move: null }

test("an agent at home may move to any other machine that answers; an offline machine is not offered at all", () => {
  const { selected, choices } = agentMoveChoices(base)
  assert.equal(selected, "home")
  assert.deepEqual(choices.map(choice => [choice.value, choice.label, choice.reachable, choice.unavailable]), [["home", "Mac", true, undefined], ["b3", "b3", true, undefined]])
})

test("a machine being reached is offered but cannot be moved to yet, and one that gave up is not offered", () => {
  const reconnecting: KernelItem = { ...item("slow", "Slow"), connectivity: { state: "reconnecting", reason: "retrying" } }
  const unreachable: KernelItem = { ...item("gone", "Gone"), connectivity: { state: "unreachable", reason: "refused" } }
  const state: KernelsState = { order: ["home", "slow", "gone"] as KernelId[], byId: { home: item("home", "Mac"), slow: reconnecting, gone: unreachable } }
  const { choices } = agentMoveChoices({ ...base, kernels: state })
  assert.deepEqual(choices.map(choice => [choice.value, choice.reachable, choice.unavailable]), [["home", true, undefined], ["slow", false, "Slow is not reachable"]])
})

test("an agent whose provider cannot move its native session lists every other machine that answers as unavailable with the reason", () => {
  const { choices } = agentMoveChoices({ ...base, provider: "claude" })
  assert.deepEqual(choices.map(choice => choice.unavailable), [undefined, "claude cannot move its native session to another machine yet"])
  assert.equal(agentMoveChoices({ ...base, provider: null }).choices[1]!.unavailable, "Reading this agent’s provider…")
})

test("a moved agent offers only home, and a move the machine holds offers only its cancellation", () => {
  const away = agentMoveChoices({ ...base, executesOn: "b3" })
  assert.equal(away.selected, "b3")
  assert.deepEqual(away.choices.map(choice => [choice.value, choice.unavailable]), [["b3", undefined], ["home", undefined]])
  const waiting: AgentMove = { destination: "b3" as KernelId, state: "waiting_for_turn" }
  const pending = agentMoveChoices({ ...base, move: waiting })
  assert.deepEqual(pending.choices.map(choice => [choice.value, choice.label, choice.unavailable]), [["home", "Mac", undefined], [cancelMoveChoice, "Cancel move to b3", undefined]])
  assert.deepEqual(agentMoveChoices({ ...base, move: { destination: null, state: "moving" } }).choices.at(-1)!.label, "Cancel move to Mac")
})

test("a failed move keeps its cancellation and a retry beside the machines the agent can still go to", () => {
  const failed: AgentMove = { destination: "b3" as KernelId, state: "failed", reason: "Project setup failed" }
  const atHome = agentMoveChoices({ ...base, move: failed })
  assert.deepEqual(atHome.choices.map(choice => choice.value), ["home", "b3", retryMoveChoice, cancelMoveChoice])
  assert.deepEqual(atHome.choices.slice(-2).map(choice => choice.label), ["Retry move to b3", "Cancel move to b3"])
  // The target binding was published before setup failed: the agent still offers home.
  const bound = agentMoveChoices({ ...base, executesOn: "b3", move: failed })
  assert.deepEqual(bound.choices.map(choice => choice.value), ["b3", "home", retryMoveChoice, cancelMoveChoice])
})

// Review 5967465864 P2-2: the existing agent's machine picker shows what New Room shows; an outdated kernel is there, disabled, with its update words.
test("an online machine that needs an update is shown as a destination, disabled with its Update needed words", () => {
  const message = `Update needed: this machine runs protocol 1005, needs ${webMinimumKernelProtocol}`
  const outdated: KernelItem = { ...item("old", "Old Mac"), machinePresence: "online", link: { state: "needs-update", protocol: 1005 }, connectivity: { state: "needs-update", protocol: 1005 } }
  const state: KernelsState = { order: ["home", "b3", "old"] as KernelId[], byId: { home: item("home", "Mac"), b3: item("b3", "b3"), old: outdated } }
  const { choices } = agentMoveChoices({ ...base, kernels: state })
  assert.deepEqual(choices.map(choice => [choice.value, choice.reachable, choice.unavailable]), [
    ["home", true, undefined], ["b3", true, undefined], ["old", false, message],
  ])
  assert.deepEqual(agentMoveChoices({ ...base, kernels: state, provider: "claude" }).choices.at(-1)!.unavailable, message, "the update is said before what the provider cannot do")
})

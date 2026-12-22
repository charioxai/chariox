// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
import { FakeKernel, mount } from "./shell-test-support.js"

const connected = { state: "ready", protocol: 1042 } as const
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
const installation = (installation_id: string, app_id: string, display_name: string) => ({
  channel: "release", dev_room_id: null, installation_id, app_id, generation: "2", display_name,
  active_release: { version: "1.0.0", publisher_id: "pub", package_digest: "sha256:00", schema_version: 2, display_name },
  pending_generation: null, admission_paused: false, data_kept: false, events: [],
})
type Permission = { agent_id: string; agent_name: string; decision: "always" | "deny"; decided_at_ms: number }

/** Answers as a 1042 kernel does (both List and Revoke answer with the installation's list), or refuses as a 1041 kernel. */
function scriptKernel(kernel: FakeKernel, kept: Map<string, Permission[]> | "older") {
  const original = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListAppInstallations" in request) {
      return { AppInstallationsListed: { installations: [installation("inst-todo", "com.chariox.todo", "Todo"), installation("inst-notes", "com.example.notes", "Notes")], next_cursor: null } } as T
    }
    if ("ListAppAgentPermissions" in request || "RevokeAppAgentPermission" in request) {
      kernel.requests.push(request)
      if (kept === "older") throw new Error(`unknown variant \`${Object.keys(request)[0]}\``)
      const body = (request.ListAppAgentPermissions ?? request.RevokeAppAgentPermission) as { installation_id: string; agent_id?: string }
      const list = (kept.get(body.installation_id) ?? []).filter(permission => permission.agent_id !== body.agent_id)
      kept.set(body.installation_id, list)
      return { AppAgentPermissions: { installation_id: body.installation_id, permissions: list } } as T
    }
    return original<T>(request)
  }
}

async function openSettingsApps(shell: Awaited<ReturnType<typeof mount>>) {
  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='apps']")
  await settle()
}

test("row 1473: the app_agent_prompt card is in the pinned registry, so web shows it as a person card", () => {
  assert.equal(runtimeCardClass("app_agent_prompt"), "person action or answer")
  const copy = (runtimeCardCopy as Readonly<Record<string, Readonly<Record<string, string>>>>).app_agent_prompt
  assert.ok(copy, "the registry carries the card's copy")
  assert.deepEqual([copy.allow_once, copy.always, copy.deny], ["Allow once", "Always", "Deny"])
  assert.deepEqual([copy.settings_heading, copy.settings_always, copy.settings_deny, copy.settings_revoke], ["Can message your agents", "Always allowed", "Denied", "Revoke"])
})

test("row 1473: Settings > Apps lists the agents an App may or may not message, and Revoke re-renders from the kernel's answer", async t => {
  const shell = await mount(t)
  const kept = new Map<string, Permission[]>([["inst-todo", [
    { agent_id: "agent-planner", agent_name: "Planner", decision: "always", decided_at_ms: 1 },
    { agent_id: "agent-gone", agent_name: "", decision: "deny", decided_at_ms: 2 },
  ]]])
  scriptKernel(shell.kernel, kept)
  await openSettingsApps(shell)

  const asked = shell.kernel.requests.filter(request => "ListAppAgentPermissions" in request).map(request => (request.ListAppAgentPermissions as { installation_id: string }).installation_id)
  assert.deepEqual([...asked].sort(), ["inst-notes", "inst-todo"], "each installed App's kept answers are read")
  const section = shell.doc.querySelector<HTMLElement>("[data-app-agent-permissions='inst-todo']")
  assert.ok(section, "Todo shows its section")
  assert.equal(section.querySelector("h4")?.textContent, "Can message your agents")
  const rows = [...section.querySelectorAll<HTMLElement>("[data-app-agent-permission]")]
  assert.deepEqual(rows.map(row => [row.querySelector(".settings-kernel-name")?.textContent, row.querySelector(".nav-row-count")?.textContent, row.querySelector("button")?.textContent]), [
    ["Planner", "Always allowed", "Revoke"],
    ["Removed agent", "Denied", "Revoke"],
  ])
  assert.ok(!shell.doc.querySelector("[data-app-agent-permissions='inst-notes']"), "an App with no kept answers shows nothing")
  assert.ok(section.previousElementSibling?.matches("[data-settings-installed-app='inst-todo']"), "the section sits under its App")

  await shell.click("[data-app-agent-permission='agent-planner'] [data-action='revoke-app-agent-permission']")
  await settle()
  const revoke = shell.kernel.requests.find(request => "RevokeAppAgentPermission" in request)
  assert.deepEqual(revoke, { RevokeAppAgentPermission: { installation_id: "inst-todo", agent_id: "agent-planner" } })
  assert.deepEqual([...shell.doc.querySelectorAll("[data-app-agent-permissions='inst-todo'] [data-app-agent-permission]")].map(row => row.getAttribute("data-app-agent-permission")), ["agent-gone"])

  await shell.click("[data-app-agent-permission='agent-gone'] [data-action='revoke-app-agent-permission']")
  await settle()
  assert.ok(!shell.doc.querySelector("[data-app-agent-permissions='inst-todo']"), "the section goes with its last answer")
  assert.ok(!shell.doc.querySelector(".toast"), "nothing is announced")
})

test("row 1473: a kernel older than 1042 refuses the list as unknown, and Settings > Apps shows no section and no notice", async t => {
  const shell = await mount(t)
  scriptKernel(shell.kernel, "older")
  await openSettingsApps(shell)
  assert.ok(shell.kernel.requests.some(request => "ListAppAgentPermissions" in request))
  assert.ok(shell.doc.querySelector("[data-settings-installed-app='inst-todo']"), "the App is still listed")
  assert.ok(!shell.doc.querySelector("[data-app-agent-permissions]"))
  assert.ok(!shell.doc.querySelector(".toast"))
  assert.ok(!/Can message your agents|unknown variant/.test(shell.doc.querySelector(".settings-window")?.textContent ?? ""))
})

test("row 1473: the section shows on a phone too", async t => {
  const shell = await mount(t, { compact: true })
  scriptKernel(shell.kernel, new Map([["inst-todo", [{ agent_id: "agent-planner", agent_name: "Planner", decision: "deny", decided_at_ms: 1 }]]]))
  await act(async () => { shell.kernel.setStatus(connected) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await settle()
  await shell.click("[data-settings-section='apps']")
  await settle()
  assert.equal(shell.doc.querySelector("[data-app-agent-permission='agent-planner'] .nav-row-count")?.textContent, "Denied")
})

test("row 1473: two pending Revokes stay independent when the kernel answers them in reverse order", async t => {
  const shell = await mount(t)
  const planner: Permission = { agent_id: "agent-planner", agent_name: "Planner", decision: "always", decided_at_ms: 1 }
  const writer: Permission = { agent_id: "agent-writer", agent_name: "Writer", decision: "deny", decided_at_ms: 2 }
  const kept = new Map<string, Permission[]>([["inst-todo", [planner, writer]]])
  scriptKernel(shell.kernel, kept)
  await openSettingsApps(shell)
  const rows = () => [...shell.doc.querySelectorAll("[data-app-agent-permissions='inst-todo'] [data-app-agent-permission]")].map(row => row.getAttribute("data-app-agent-permission"))
  assert.deepEqual(rows(), ["agent-planner", "agent-writer"])

  // The kernel holds Planner's Revoke; Writer's answers first, from a list that still has Planner.
  let answerPlanner: (() => void) | undefined
  const scripted = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof scripted>[0]): Promise<T> => {
    const revoke = request.RevokeAppAgentPermission as { installation_id: string; agent_id: string } | undefined
    if (revoke?.agent_id === "agent-planner") {
      await new Promise<void>(resolve => { answerPlanner = resolve })
      kept.set("inst-todo", [])
      return { AppAgentPermissions: { installation_id: "inst-todo", permissions: [] } } as T
    }
    if (revoke?.agent_id === "agent-writer") return { AppAgentPermissions: { installation_id: "inst-todo", permissions: [planner] } } as T
    return scripted<T>(request)
  }

  await shell.click("[data-app-agent-permission='agent-planner'] [data-action='revoke-app-agent-permission']")
  await shell.click("[data-app-agent-permission='agent-writer'] [data-action='revoke-app-agent-permission']")
  await settle()
  assert.deepEqual(rows(), [], "both Revokes show at once, and Writer's answer does not bring Planner back")
  assert.ok(answerPlanner, "Planner's Revoke reached the kernel")
  await act(async () => { answerPlanner?.() })
  await settle()
  assert.deepEqual(rows(), [], "Planner's later answer still settles")
  assert.ok(!shell.doc.querySelector("[data-app-agent-permissions='inst-todo']"), "the section goes with its last answer")
})

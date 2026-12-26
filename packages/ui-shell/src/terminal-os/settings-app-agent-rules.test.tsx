// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { FakeKernel, mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
type Switch = "allow" | "ask" | "off"
type Group = { id: string; name: string; does: "read" | "change"; labels?: string[]; start: Switch; value: Switch }
const mailGroups = (): Group[] => [
  { id: "read", name: "Read mail", does: "read", labels: ["private"], start: "allow", value: "allow" },
  { id: "send", name: "Send mail", does: "change", labels: ["reaches_people"], start: "allow", value: "ask" },
  { id: "erase", name: "Delete mail for good", does: "change", labels: ["permanent"], start: "allow", value: "ask" },
]
const installation = (installation_id: string, app_id: string, display_name: string, agent_groups: Group[]) => ({
  channel: "release", dev_room_id: null, installation_id, app_id, generation: "2", display_name, agent_groups,
  active_release: { version: "1.0.0", publisher_id: "pub", package_digest: "sha256:00", schema_version: 3, display_name },
  pending_generation: null, admission_paused: false, data_kept: false, events: [],
})

/** Answers as the machine does: the switch is in the App's record, a change answers with the whole set of rules. */
function scriptKernel(kernel: FakeKernel, state: { groups: Group[]; refuse?: boolean }) {
  let exceptions = [
    { exception_id: "e1", group: "send", agent_id: "agent-planner", agent_name: "Planner", scope: { accountId: "work" }, created_at_ms: 1, uses: 4 },
    { exception_id: "e2", group: "send", agent_id: "agent-gone", agent_name: "", created_at_ms: 2, uses: 0 },
  ]
  const original = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListAppInstallations" in request) return { AppInstallationsListed: { installations: [installation("inst-mail", "com.chariox.mail", "Mail", state.groups), installation("inst-old", "com.example.old", "Old", [])], next_cursor: null } } as T
    if ("ListAppAgentRules" in request || "SetAppAgentRule" in request) {
      kernel.requests.push(request)
      const change = (request.SetAppAgentRule as { change?: { switch?: { group: string; value: Switch }; end_exception?: { exception_id: string } } } | undefined)?.change
      if (change && state.refuse) throw new Error("The machine is busy.")
      if (change?.switch) { const { group, value } = change.switch; state.groups = state.groups.map(entry => entry.id === group ? { ...entry, value } : entry) }
      if (change?.end_exception) { const ended = change.end_exception.exception_id; exceptions = exceptions.filter(entry => entry.exception_id !== ended) }
      return { AppAgentRules: { installation_id: "inst-mail", groups: state.groups, exceptions } } as T
    }
    return original<T>(request)
  }
}

async function openRules(t: Parameters<typeof mount>[0], state: { groups: Group[]; refuse?: boolean }, compact = false) {
  const shell = await mount(t, compact ? { compact: true } : {})
  scriptKernel(shell.kernel, state)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1063 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await settle()
  await shell.click("[data-settings-section='apps']")
  await settle()
  const line = () => shell.doc.querySelector("[data-settings-installed-app='inst-mail'] .settings-app-meta")?.textContent
  assert.equal(line(), "Asks for 2 · v1.0.0")
  assert.ok(!shell.doc.querySelector("[data-settings-installed-app='inst-old'] [data-action='app-agent-rules']"), "an App that says nothing has no switches to show")
  await shell.click("[data-settings-installed-app='inst-mail'] [data-action='app-agent-rules']")
  await settle()
  const popup = shell.doc.querySelector<HTMLElement>("[data-app-agent-rules='inst-mail']")
  assert.ok(popup)
  const value = (group: string) => popup.querySelector(`[data-agent-group='${group}'] [aria-haspopup='menu']`)?.getAttribute("data-value")
  const choose = async (group: string, next: Switch) => {
    await shell.click(`[data-agent-group='${group}'] [aria-haspopup='menu']`)
    await shell.click(`[role='menuitemradio'][data-choice='${next}']`)
    await settle()
  }
  return { shell, popup, line, value, choose }
}

test("row 1769: Settings > Apps shows what agents may do in an App, in the App's words and the facts it states", async t => {
  const { shell, popup, value } = await openRules(t, { groups: mailGroups() })
  assert.match(popup.textContent ?? "", /What agents may do in Mail/)
  assert.match(popup.textContent ?? "", /This is for Mail only, not for a website where the agent is signed in\./)
  assert.deepEqual([...popup.querySelectorAll("[data-agent-group]")].map(row => [row.querySelector(".settings-kernel-name")?.textContent, row.querySelector("button .settings-app-meta")?.textContent ?? null, row.querySelector(".nav-row-count")?.textContent]), [
    ["Read mail", "Private content", "Allow"],
    ["Send mail", "Goes out to other people", "Ask"],
    ["Delete mail for good", "Cannot be undone", "Ask"],
  ])
  assert.equal(value("send"), "ask")
  assert.deepEqual([...popup.querySelectorAll("[data-agent-exception]")].map(row => [...row.querySelectorAll(".settings-kernel-name, .settings-app-meta")].map(line => line.textContent)), [
    ["Planner: always for work", "Used 4 times"],
    ["Removed agent: always", "Not used yet"],
  ])
  assert.ok(!/kernel/i.test(shell.doc.querySelector("[data-app-agent-rules]")?.textContent ?? ""))
})

test("row 1769: a switch and a removed exception reach the machine, and the App's row says the same", async t => {
  const { shell, popup, line, value, choose } = await openRules(t, { groups: mailGroups() })
  await choose("send", "off")
  assert.deepEqual(shell.kernel.requests.filter(request => "SetAppAgentRule" in request), [{ SetAppAgentRule: { installation_id: "inst-mail", change: { switch: { group: "send", value: "off" } } } }])
  assert.equal(value("send"), "off")
  assert.equal(line(), "Asks for 1 · 1 off · v1.0.0")
  await shell.click("[data-agent-exception='e1'] [data-action='end-agent-exception']")
  await settle()
  assert.deepEqual(shell.kernel.requests.filter(request => "SetAppAgentRule" in request).at(-1), { SetAppAgentRule: { installation_id: "inst-mail", change: { end_exception: { exception_id: "e1" } } } })
  assert.deepEqual([...popup.querySelectorAll("[data-agent-exception]")].map(row => row.getAttribute("data-agent-exception")), ["e2"])
})

test("row 1769: a refused switch goes back and says so", async t => {
  const { shell, value, choose, line } = await openRules(t, { groups: mailGroups(), refuse: true })
  await choose("send", "allow")
  assert.equal(value("send"), "ask")
  assert.equal(line(), "Asks for 2 · v1.0.0")
  assert.match(shell.doc.querySelector(".toast")?.textContent ?? "", /Couldn’t change what agents may do/)
})

test("row 1769: the switches open on a phone too", async t => {
  const { value, choose } = await openRules(t, { groups: mailGroups() }, true)
  await choose("erase", "allow")
  assert.equal(value("erase"), "allow")
})

test("row 2248: Camera settings show Allow and Off only, and map stored Ask to Off", async t => {
  const cameraGroups: Group[] = [
    { id: "capture", name: "Take photos and videos", does: "change", labels: ["private"], start: "off", value: "ask" },
  ]
  const shell = await mount(t, {})
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListAppInstallations" in request) {
      return { AppInstallationsListed: { installations: [installation("inst-camera", "com.chariox.camera", "Camera", cameraGroups)], next_cursor: null } } as T
    }
    if ("ListAppAgentRules" in request || "SetAppAgentRule" in request) {
      shell.kernel.requests.push(request)
      const change = (request.SetAppAgentRule as { change?: { switch?: { group: string; value: Switch } } } | undefined)?.change
      if (change?.switch) cameraGroups[0] = { ...cameraGroups[0]!, value: change.switch.value }
      return { AppAgentRules: { installation_id: "inst-camera", groups: cameraGroups, exceptions: [] } } as T
    }
    return original<T>(request)
  }
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1063 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await settle()
  await shell.click("[data-settings-section='apps']")
  await settle()
  assert.equal(shell.doc.querySelector("[data-settings-installed-app='inst-camera'] .settings-app-meta")?.textContent, "1 off · v1.0.0")
  await shell.click("[data-settings-installed-app='inst-camera'] [data-action='app-agent-rules']")
  await settle()
  const popup = shell.doc.querySelector<HTMLElement>("[data-app-agent-rules='inst-camera']")
  assert.ok(popup)
  assert.equal(popup.querySelector("[data-agent-group='capture'] [aria-haspopup='menu']")?.getAttribute("data-value"), "off")
  await shell.click("[data-agent-group='capture'] [aria-haspopup='menu']")
  const choices = [...shell.doc.querySelectorAll("[role='menuitemradio']")].map(el => el.getAttribute("data-choice"))
  assert.deepEqual(choices, ["allow", "off"], "Camera must show only Allow and Off, never Ask")
  await shell.click("[role='menuitemradio'][data-choice='allow']")
  await settle()
  assert.equal(popup.querySelector("[data-agent-group='capture'] [aria-haspopup='menu']")?.getAttribute("data-value"), "allow")
})

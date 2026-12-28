// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import type { KernelEventRecord } from "@chariox/terminal-domain"

import { FakeKernel, mount } from "./shell-test-support.js"
import { personOnlyControlNames, shellUiDeclarations } from "./ui-actions/shell-ui-catalogue.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 30)) })
type Switch = "allow" | "ask" | "off"

/** A machine that sends texts (or not), and publishes its switch on the live agent_texts feed. */
function scriptKernel(kernel: FakeKernel, state: { value: Switch; sendsTexts?: boolean; refuse?: boolean; unknown?: boolean }) {
  const rulesOf = (value: Switch) => ({
    installation_id: "chariox:texts",
    groups: [{ id: "send", name: "Send texts", does: "change", labels: ["reaches_people"], start: "allow", value }],
    exceptions: [],
  })
  const emitAgentTexts = () => {
    if (state.unknown) return
    const data = rulesOf(state.value)
    kernel.emit({ event: "kernel_resource_changed", resource: "agent_texts", params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
  }
  const push = kernel.pushResources.bind(kernel)
  kernel.pushResources = async (watches = kernel.resourceWatches) => {
    await push(watches)
    if (watches.some(watch => watch.resource === "messages")) {
      const data = { result: { status: { sms_capable: state.sendsTexts ?? true, modem_name: null, unread_count: 0, threads_revision: 1, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] } } } }
      kernel.emit({ event: "kernel_resource_changed", resource: "messages", params: {}, revision: JSON.stringify(data), body: { snapshot: { data } } } as unknown as KernelEventRecord)
    }
    if (watches.some(watch => watch.resource === "agent_texts")) emitAgentTexts()
  }
  const original = kernel.send.bind(kernel)
  kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    const asked = (request.ListAppAgentRules ?? request.SetAppAgentRule) as { installation_id: string; change?: { switch?: { value: Switch } } } | undefined
    if (asked?.installation_id === "chariox:texts") {
      kernel.requests.push(request)
      if (state.unknown) return { AppRequestFailed: { code: "not_found" } } as T
      if (asked.change && state.refuse) throw new Error("The machine is busy.")
      state.value = asked.change?.switch?.value ?? state.value
      const rules = rulesOf(state.value)
      if (asked.change && kernel.resourceWatches.some(watch => watch.resource === "agent_texts")) emitAgentTexts()
      return { AppAgentRules: rules } as T
    }
    return original<T>(request)
  }
  return {
    changeElsewhere: async (next: Switch) => {
      state.value = next
      await act(async () => {
        if (kernel.resourceWatches.some(watch => watch.resource === "agent_texts")) emitAgentTexts()
      })
      await settle()
    },
  }
}

async function openApps(t: Parameters<typeof mount>[0], state: Parameters<typeof scriptKernel>[1], compact = false) {
  const shell = await mount(t, compact ? { compact: true } : {})
  const ctl = scriptKernel(shell.kernel, state)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1063 }) })
  await settle()
  await shell.click("[data-dock-item='settings']")
  await settle()
  await shell.click("[data-settings-section='apps']")
  await settle()
  const row = () => shell.doc.querySelector<HTMLElement>("[data-agent-texts]")
  const value = () => row()?.querySelector("[aria-haspopup='menu']")?.getAttribute("data-value")
  const choose = async (next: Switch) => {
    await shell.click("[data-agent-texts] [aria-haspopup='menu']")
    await shell.click(`[role='menuitemradio'][data-choice='${next}']`)
    await settle()
  }
  return { shell, row, value, choose, changeElsewhere: ctl.changeElsewhere }
}

for (const compact of [false, true]) test(`row 1628: Settings > Apps lets the person allow, ask or turn off agents' texts${compact ? " on a phone" : ""}`, async t => {
  const { shell, row, value, choose } = await openApps(t, { value: "ask" }, compact)
  assert.equal(value(), "ask")
  assert.match(row()?.textContent ?? "", /Send texts/)
  assert.match(row()?.textContent ?? "", /You see each text and tap Send before it goes out/)
  assert.ok(!/kernel/i.test(row()?.textContent ?? ""))
  await choose("off")
  assert.equal(value(), "off")
  assert.match(row()?.textContent ?? "", /Agents cannot send texts/)
  await choose("allow")
  assert.match(row()?.textContent ?? "", /A number that may cost extra still asks you/)
  assert.deepEqual(shell.kernel.requests.filter(request => "SetAppAgentRule" in request), ["off", "allow"].map(next => (
    { SetAppAgentRule: { installation_id: "chariox:texts", change: { switch: { group: "send", value: next } } } })))
})

test("row 1628: a refused change goes back and says so", async t => {
  const { shell, value, choose } = await openApps(t, { value: "ask", refuse: true })
  await choose("allow")
  assert.equal(value(), "ask")
  assert.match(shell.doc.querySelector(".toast")?.textContent ?? "", /Couldn’t change whether agents may send texts/)
})

test("row 1628: a machine that sends no texts, or does not know the switch yet, shows none", async t => {
  const without = await openApps(t, { value: "ask", sendsTexts: false })
  assert.equal(without.row(), null)
  assert.ok(!without.shell.kernel.resourceWatches.some(watch => watch.resource === "agent_texts"))
  const older = await openApps(t, { value: "ask", unknown: true })
  assert.equal(older.row(), null)
})

for (const compact of [false, true]) test(`row 2068: Send texts updates live while Settings > Apps stays open when changed elsewhere${compact ? " on a phone" : ""}`, async t => {
  const { row, value, changeElsewhere } = await openApps(t, { value: "ask" }, compact)
  assert.equal(value(), "ask")
  assert.match(row()?.textContent ?? "", /You see each text and tap Send before it goes out/)
  await changeElsewhere("allow")
  assert.equal(value(), "allow")
  assert.match(row()?.textContent ?? "", /Agents send texts without asking/)
  await changeElsewhere("off")
  assert.equal(value(), "off")
  assert.match(row()?.textContent ?? "", /Agents cannot send texts/)
})

test("row 1628: no action an agent can run on the person's screen changes what agents may do", async t => {
  const { row } = await openApps(t, { value: "ask" })
  // An agent runs an action by its name; a control without one, or with a person-only one, is out of reach.
  assert.equal(row()?.querySelector("[data-ui-action]"), null)
  const declared = shellUiDeclarations as readonly { readonly name: string; readonly description: string; readonly inputSchema: unknown }[]
  const says = declared.filter(action => /agent.?(rule|switch|text)|agents may|send texts?\b|chariox:texts/i.test(JSON.stringify(action)))
  assert.deepEqual(says.map(action => action.name), [])
  assert.ok(personOnlyControlNames.length > 0)
})

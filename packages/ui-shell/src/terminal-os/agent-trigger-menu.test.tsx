// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentRef, Navigator } from "@chariox/terminal-domain"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { AgentTriggerMenu } from "./agent-trigger-menu.js"
import { useAgentTriggers } from "./data/use-agent-triggers.js"

const agent = { kernelId: "k", sessionId: "s1", agentId: "a1" } as AgentRef

async function menu(
  t: { after(run: () => Promise<void>): void },
  kind: "http" | "schedule",
  answer: () => Promise<unknown>,
  options: { create?: (request: Record<string, unknown>) => Promise<void>; close?: () => void } = {},
) {
  const host = document.createElement("div"), anchor = document.createElement("button")
  document.body.append(host, anchor)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); anchor.remove() })
  const asked: unknown[] = []
  const render = () => act(async () => root.render(<AgentTriggerMenu kind={kind} anchor={anchor} agent={agent}
    create={options.create ?? (async () => {})} close={options.close ?? (() => {})}
    ask={async request => { asked.push(request); return answer() }} />))
  await render()
  return {
    asked,
    render,
    text: () => document.querySelector("[data-visitor-access]")?.textContent,
    alert: () => document.querySelector<HTMLElement>(".agent-trigger-menu [role='alert']")?.textContent?.trim(),
    click: async (label: string) => {
      const target = [...document.querySelectorAll<HTMLButtonElement>(".agent-trigger-menu button")].find(b => b.textContent?.trim() === label)
      assert.ok(target, `button ${label} should exist`)
      await act(async () => { target.click(); await Promise.resolve(); await Promise.resolve() })
    },
  }
}

test("row 1860: the HTTP trigger menu says that everybody who uses the address has their own agent", async t => {
  const opened = await menu(t, "http", async () => ({ AgentVisitorAccessRead: { refused: null } }))
  assert.equal(opened.text(), "Each person who uses this address gets their own agent. These agents can read this folder but not change it, and they cannot see each other's files. Programs that call this address share one agent.")
  await opened.render()
  assert.deepEqual(opened.asked, [{ ReadAgentVisitorAccess: { session_id: "s1", agent_id: "a1" } }], "it is asked once")
})

test("row 1860: where people are refused, the menu gives the machine's reason", async t => {
  const opened = await menu(t, "http", async () => ({ AgentVisitorAccessRead: { refused: "this agent works on another computer" } }))
  assert.equal(opened.text(), "Only programs can use this address: this agent works on another computer.")
})

test("row 1860: without an answer the menu does not promise anything", async t => {
  t.mock.method(console, "error", () => {})
  const opened = await menu(t, "http", async () => { throw Error("offline") })
  assert.equal(opened.text(), "Chariox could not check who can use this address.")
})

test("row 1860: a schedule has no visitors", async t => {
  const opened = await menu(t, "schedule", async () => ({}))
  assert.equal(opened.text(), undefined)
  assert.deepEqual(opened.asked, [])
})

test("row 2046: useAgentTriggers.ask forwards visitor access requests through the data layer", async t => {
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const seen: Array<{ readonly kernelId: string; readonly request: Record<string, unknown> }> = []
  let askFn!: (request: Record<string, unknown>) => Promise<unknown>
  const navigator = {
    requestKernel: async (kernelId: string, request: Record<string, unknown>) => {
      seen.push({ kernelId, request })
      return { AgentVisitorAccessRead: { refused: null } }
    },
  } as unknown as Navigator
  function Harness() {
    askFn = useAgentTriggers(navigator, agent, []).ask
    return null
  }
  await act(async () => root.render(<Harness />))
  const reply = await askFn({ ReadAgentVisitorAccess: { session_id: "s1", agent_id: "a1" } })
  assert.deepEqual(reply, { AgentVisitorAccessRead: { refused: null } })
  assert.deepEqual(seen, [{ kernelId: "k", request: { ReadAgentVisitorAccess: { session_id: "s1", agent_id: "a1" } } }])
})

test("row 2411: an HTTP trigger creation failure keeps the menu open and tells the person what is wrong and what to do", async t => {
  t.mock.method(console, "error", () => {})
  let closed = 0, attempt = 0
  const opened = await menu(t, "http", async () => ({ AgentVisitorAccessRead: { refused: null } }), {
    create: async () => {
      attempt += 1
      if (attempt === 1) throw new Error("local transport `agent HTTP trigger` failed: This machine is missing the local HTTP trigger server; reinstall or update Chariox and try again. (code=local_transport_error retryable=true)")
      if (attempt === 2) throw new Error("local transport `agent HTTP trigger` failed: local HTTP gateway build failed (exit status: 1); run chariox-cli serve prepare and retry (code=local_transport_error retryable=true)")
    },
    close: () => { closed += 1 },
  })
  await opened.click("Add HTTP trigger")
  assert.equal(closed, 0, "menu stays open after failure")
  assert.equal(opened.alert(), "This machine is missing the local HTTP trigger server; reinstall or update Chariox and try again.")

  await opened.click("Add HTTP trigger")
  assert.equal(closed, 0)
  const fallback = opened.alert() ?? ""
  assert.match(fallback, /HTTP trigger/i)
  assert.match(fallback, /try again/i)
  assert.doesNotMatch(fallback, /local transport|exit status|code=|serve prepare/i)

  await opened.click("Add HTTP trigger")
  assert.equal(closed, 1, "menu closes once retry succeeds")
  assert.equal(opened.alert(), undefined)
})

test("row 2411: a schedule trigger creation failure shows a plain alert in the menu", async t => {
  t.mock.method(console, "error", () => {})
  let closed = 0
  const opened = await menu(t, "schedule", async () => ({}), {
    create: async () => { throw new Error("local transport `agent schedule` failed: ECONNREFUSED (code=local_transport_error retryable=true)") },
    close: () => { closed += 1 },
  })
  await opened.click("Add schedule")
  assert.equal(closed, 0)
  const alert = opened.alert() ?? ""
  assert.match(alert, /schedule/i)
  assert.match(alert, /try again/i)
  assert.doesNotMatch(alert, /ECONNREFUSED|local transport|code=/i)
})

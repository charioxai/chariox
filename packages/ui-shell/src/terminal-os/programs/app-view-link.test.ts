// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { createAppChromeBridge } from "./app-view-chrome-bridge.js"
import { appLink, openAppLink } from "./app-view-link.js"

const pageWith = (isActive: boolean) => {
  const clicked: Record<string, string>[] = []
  const page = {
    defaultView: { navigator: { userActivation: { isActive } } },
    createElement: () => { const link: Record<string, unknown> = {}; link.click = () => { const { click: _click, ...rest } = link; clicked.push(rest as Record<string, string>) }; return link },
  } as unknown as Document
  return { page, clicked }
}

test("only an exact web address is a link an App can open", () => {
  assert.equal(appLink({ url: "https://example.com/a?b=1#c" }), "https://example.com/a?b=1#c")
  assert.equal(appLink({ url: "http://example.com" }), "http://example.com/")
  for (const url of ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x", "mailto:a@example.com", "https:example.com", "https:///example.com", "https://bank.example@example.net/", "https://example.com/\u202Egpj", " https://example.com", "https://example.com\\@example.net", `https://example.com/${"a".repeat(8192)}`, 7, null]) {
    assert.equal(appLink({ url }), null, String(url).slice(0, 60))
  }
  assert.equal(appLink("https://example.com/"), null)
})

test("the person's click opens it in a new tab that learns nothing about this page", async () => {
  const { page, clicked } = pageWith(true)
  assert.deepEqual(await openAppLink({ url: "https://example.com/" }, page, null), { state: "opened" })
  assert.deepEqual(clicked, [{ href: "https://example.com/", target: "_blank", rel: "noopener noreferrer" }])
})

test("without a click nothing opens", async () => {
  const { page, clicked } = pageWith(false), kiosk: string[] = []
  await assert.rejects(openAppLink({ url: "https://example.com/" }, page, null), { code: "LINK_NEEDS_CLICK" })
  await assert.rejects(openAppLink({ url: "https://example.com/" }, page, async href => { kiosk.push(href); return true }), { code: "LINK_NEEDS_CLICK" })
  assert.deepEqual([clicked, kiosk], [[], []])
})

test("where this screen is the whole device, the Chariox browser opens it", async () => {
  const { page, clicked } = pageWith(true), kiosk: string[] = []
  await openAppLink({ url: "https://example.com/" }, page, async href => { kiosk.push(href); return true })
  assert.deepEqual([clicked, kiosk], [[], ["https://example.com/"]])
  await assert.rejects(openAppLink({ url: "https://example.com/" }, page, async () => false), { code: "LINK_NOT_OPENED" })
})

test("an App link opens locally when onOpenLink is wired and falls back to the machine otherwise", async () => {
  const machine: string[] = [], opened: unknown[] = []
  const call = async (method: string) => { machine.push(method); return { state: "pending" } }
  const chrome = { onSetFooter: () => {}, onSetAgentPane: () => {} }
  const signed = createAppChromeBridge({ ...chrome, onOpenLink: async input => { opened.push(input); return { state: "opened" } } }).wrapCall(call)
  assert.deepEqual(await signed("host.open_link", { url: "https://example.com/" }), { state: "opened" })
  assert.deepEqual([machine, opened], [[], [{ url: "https://example.com/" }]])
  assert.deepEqual(await createAppChromeBridge(chrome).wrapCall(call)("host.open_link", { url: "https://example.com/" }), { state: "pending" })
  assert.deepEqual(machine, ["host.open_link"])
})

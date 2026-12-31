// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { act } from "react"
import { auditBanners, auditEntries } from "./programs/extension-audit.js"
import { mount } from "./shell-test-support.js"

const at = 1_000_000
const granted = (kind: string, name: string, timestamp_ms = at) => ({ kind: "home_extension.grant.created", timestamp_ms, payload: { grant: { kind, name } } })
const labels = (events: readonly Record<string, unknown>[], appNames?: ReadonlyMap<string, string>) =>
  auditBanners(auditEntries(events), at, { withinMs: 60_000, max: 5, ...(appNames ? { appNames } : {}) }).map(banner => banner.label)

test("row 1733: a stripe names an App as the person knows it, and never by its installation id", () => {
  const names = new Map([["app_2714030b", "Mail"]])
  assert.deepEqual(labels([granted("app", "app_2714030b")], names), ["Granted · Mail"])
  assert.deepEqual(labels([granted("app", "app_2714030b")]), ["Granted · App"], "before the machine has named it")
  assert.deepEqual(labels([granted("script", "fmt")], names), ["Granted · fmt"], "other extensions carry their own name")
})

test("row 1733: two Apps granted at once stay two stripes while neither has its name yet", () => {
  assert.equal(labels([granted("app", "app_1"), granted("app", "app_2")]).length, 2)
})

for (const compact of [false, true]) test(`row 1733: the agent's pane names an App without a view of its own${compact ? ", on the phone too" : ""}`, async t => {
  const shell = await mount(t, { compact })
  const original = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListHomeExtensionAudit" in request) return { HomeExtensionAuditListed: { events: [granted("app", "app_2714030b", Date.now())] } } as T
    if ("ListAppInstallations" in request) return { AppInstallationsListed: { installations: [{ installation_id: "app_2714030b", app_id: "com.chariox.mail", display_name: "Mail", has_view: false, generation: "1", active_release: { version: "1.0.0" } }], next_cursor: null } } as T
    return original<T>(request)
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1051 }))
  await shell.openRoom()
  const text = () => shell.doc.querySelector(".agent-pane")?.textContent ?? ""
  for (let i = 0; i < 60 && !text().includes("Mail"); i++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.ok(text().includes("GrantedMail: app"), text())
  assert.ok(!text().includes("app_2714030b"))
})

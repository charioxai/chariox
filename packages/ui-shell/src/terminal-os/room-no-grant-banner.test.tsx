// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const granted = (kind: string, name: string, timestamp_ms: number) => ({
  kind: "home_extension.grant.created",
  timestamp_ms,
  payload: { grant: { kind, name } },
})

for (const compact of [false, true]) test(`row 2950 / 868118(a): opening a Room never polls ListHomeExtensionAudit or shows a Granted banner in the conversation pane${compact ? " (phone)" : ""}`, async t => {
  const shell = await mount(t, { compact })
  const original = shell.kernel.send.bind(shell.kernel)
  let auditReads = 0
  shell.kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
    if ("ListHomeExtensionAudit" in request) {
      auditReads += 1
      return { HomeExtensionAuditListed: { events: [granted("app", "app_2714030b", Date.now())] } } as T
    }
    if ("ListAppInstallations" in request) {
      return { AppInstallationsListed: { installations: [{ installation_id: "app_2714030b", app_id: "com.chariox.mail", display_name: "Mail", has_view: false, generation: "1", active_release: { version: "1.0.0" } }], next_cursor: null } } as T
    }
    return original<T>(request)
  }
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1051 }))
  await shell.openRoom()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })
  const text = shell.doc.querySelector(".agent-pane")?.textContent ?? ""
  assert.equal(auditReads, 0, "Room must not issue ListHomeExtensionAudit reads for conversation banners")
  assert.doesNotMatch(text, /Granted/i, "conversation pane must not show a Granted status banner")
})

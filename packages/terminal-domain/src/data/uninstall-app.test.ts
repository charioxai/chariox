// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { isSystemAppId, SYSTEM_APP_IDS, uninstallInstalledApp } from "./uninstall-app.js"

const kernelId = "k1" as KernelId

test("row 1166: uninstallInstalledApp refuses system apps without calling kernel", async () => {
  const sent: unknown[] = []
  const navigator = { requestKernel: async (_k: KernelId, req: unknown) => { sent.push(req); return {} } }
  for (const required of [
    "com.chariox.mail",
    "com.chariox.calendar",
    "com.chariox.contacts",
    "com.chariox.phone",
    "com.chariox.camera",
    "com.chariox.files",
    "com.chariox.music",
  ]) {
    assert.equal(isSystemAppId(required), true, `${required} is a system app`)
  }
  for (const appId of SYSTEM_APP_IDS) {
    assert.equal(isSystemAppId(appId), true)
    const outcome = await uninstallInstalledApp(navigator, {
      kernelId,
      installationId: "inst-sys",
      appId,
      generation: "1",
      deleteData: true,
    })
    assert.deepEqual(outcome, { ok: false, message: "System apps cannot be deleted." })
  }
  assert.equal(sent.length, 0)
})

test("row 1166: uninstallInstalledApp sends UninstallApp with known or fetched generation and maps errors", async () => {
  const sent: unknown[] = []
  const navigator = {
    requestKernel: async (_k: KernelId, req: Record<string, unknown>) => {
      sent.push(req)
      if ("ListAppInstallations" in req) {
        return { AppInstallationsListed: { installations: [{ installation_id: "inst-todo", generation: "9" }] } }
      }
      return { AppInstallation: { installation: { installation_id: "inst-todo" } } }
    },
  }
  const ok = await uninstallInstalledApp(navigator, {
    kernelId,
    installationId: "inst-todo",
    appId: "com.chariox.todo",
    deleteData: true,
  })
  assert.deepEqual(ok, { ok: true, removedGeneration: "9" })
  assert.deepEqual(sent.at(-1), { UninstallApp: { installation_id: "inst-todo", expected_generation: "9", delete_data: true } })

  const conflict = await uninstallInstalledApp(
    { requestKernel: async () => ({ AppRequestFailed: { code: "conflict" } }) },
    { kernelId, installationId: "inst-todo", appId: "com.chariox.todo", generation: "9" },
  )
  assert.equal(conflict.ok, false)
  if (!conflict.ok) assert.match(conflict.message, /changed on the machine/i)
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { browserH264Resource, startKernelBrowserH264 } from "./kernel-browser-h264.js"
const kernel = "kernel-a" as KernelId

test("the switch writes the kernel's key and shows the value the kernel reads back", async () => {
  const sent: KernelRequest[] = []
  let h264 = true
  const service = startKernelBrowserH264(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) { h264 = (request.SetUserConfigValue as { value: string }).value === "true"; return { UserConfigUpdated: {} } }
    return { UserConfig: { config: { browser: { h264 } } } }
  })
  assert.equal(await service.read(kernel), true)
  assert.equal(await service.write(kernel, false), false)
  assert.equal(await service.write(kernel, true), true)
  assert.deepEqual(sent, [
    { GetUserConfig: null },
    { SetUserConfigValue: { path: "browser.h264", value: "false" } }, { GetUserConfig: null },
    { SetUserConfigValue: { path: "browser.h264", value: "true" } }, { GetUserConfig: null },
  ])
})

test("a kernel that does not name the setting, or does not confirm it, is an error and never shown as on or off", async () => {
  await assert.rejects(startKernelBrowserH264(async () => ({ UserConfig: { config: {} } })).read(kernel), /did not answer with its video setting/)
  await assert.rejects(startKernelBrowserH264(async () => ({})).write(kernel, false), /did not confirm/)
})

test("the resource keeps only a boolean", () => {
  assert.equal(browserH264Resource.sanitize(false), false)
  assert.equal(browserH264Resource.sanitize("false"), undefined)
})

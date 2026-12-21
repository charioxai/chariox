// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { startKernelUsageLimitResume, usageLimitResumePath, usageLimitResumeResource } from "./kernel-usage-limit-resume.js"
const kernel = "kernel-a" as KernelId

test("a kernel that names no usage-limit choice asks the person", async () => {
  const answers = [{ UserConfig: { config: {} } }, { UserConfig: { config: { agents: {} } } }, { UserConfig: { config: { agents: { usage_limit_resume: "ask" } } } }, { UserConfig: { config: { agents: { usage_limit_resume: "automatic" } } } }, { UserConfig: { config: { agents: { usage_limit_resume: "sometimes" } } } }]
  const asked: KernelRequest[] = []
  const resume = startKernelUsageLimitResume(async (_kernel, request) => { asked.push(request); return answers.shift()! })
  for (const shown of ["ask", "ask", "ask", "automatic", "ask"]) assert.equal(await resume.read(kernel), shown)
  assert.deepEqual(asked[0], { GetUserConfig: null })
})

test("choosing sets the kernel key and reads back the value the kernel confirms", async () => {
  const sent: KernelRequest[] = []
  let value = "ask"
  const resume = startKernelUsageLimitResume(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) { value = (request.SetUserConfigValue as { value: string }).value; return { UserConfigUpdated: {} } }
    return { UserConfig: { config: { agents: { usage_limit_resume: value } } } }
  })
  assert.equal(await resume.write(kernel, "automatic"), "automatic")
  assert.equal(await resume.write(kernel, "ask"), "ask")
  assert.deepEqual(sent, [
    { SetUserConfigValue: { path: usageLimitResumePath, value: "automatic" } }, { GetUserConfig: null },
    { SetUserConfigValue: { path: usageLimitResumePath, value: "ask" } }, { GetUserConfig: null },
  ])
  assert.equal(usageLimitResumePath, "agents.usage_limit_resume")
})

test("a kernel that does not answer with its settings, or does not confirm, is an error", async () => {
  await assert.rejects(startKernelUsageLimitResume(async () => ({ Error: { code: "x" } })).read(kernel), /did not answer with its settings/)
  await assert.rejects(startKernelUsageLimitResume(async () => ({})).write(kernel, "automatic"), /did not confirm/)
  await assert.rejects(startKernelUsageLimitResume(async () => { throw new Error("unsupported user config key") }).write(kernel, "automatic"), /unsupported user config key/)
})

test("the resource keeps only a choice the kernel knows", () => {
  assert.equal(usageLimitResumeResource.sanitize("automatic"), "automatic")
  assert.equal(usageLimitResumeResource.sanitize("ask"), "ask")
  assert.equal(usageLimitResumeResource.sanitize("never"), undefined)
  assert.equal(usageLimitResumeResource.sanitize(true), undefined)
})

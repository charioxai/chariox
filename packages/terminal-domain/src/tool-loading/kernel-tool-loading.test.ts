// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { assistantToolLoadingPath, assistantToolLoadingResource, roomAgentToolLoadingPath, roomAgentToolLoadingResource, startKernelToolLoading } from "./kernel-tool-loading.js"

const kernel = "k1" as KernelId

test("supports checks GetUserConfigSchema for both tool loading keys", async () => {
  const asked: KernelRequest[] = []
  const answers = [
    { UserConfigSchema: { entries: [{ path: assistantToolLoadingPath }, { path: roomAgentToolLoadingPath }] } },
    { UserConfigSchema: { entries: [{ path: "agents.usage_limit_resume" }] } },
    {},
  ]
  const service = startKernelToolLoading(async (_kernel, request) => { asked.push(request); return answers.shift()! })
  assert.equal(await service.supports(kernel), true)
  assert.equal(await service.supports(kernel), false)
  assert.equal(await service.supports(kernel), false)
  assert.deepEqual(asked[0], { GetUserConfigSchema: null })
})

test("read defaults to upfront for Assistants and on_demand for Room agents, and ignores unknown values", async () => {
  const asked: KernelRequest[] = []
  const answers = [
    { UserConfig: { config: {} } },
    { UserConfig: { config: { agents: {} } } },
    { UserConfig: { config: { agents: { assistant_tool_loading: "on_demand", room_agent_tool_loading: "upfront" } } } },
    { UserConfig: { config: { agents: { assistant_tool_loading: "bogus", room_agent_tool_loading: "bogus" } } } },
  ]
  const service = startKernelToolLoading(async (_kernel, request) => { asked.push(request); return answers.shift()! })
  assert.deepEqual(await service.read(kernel), { assistant: "upfront", roomAgent: "on_demand" })
  assert.deepEqual(await service.read(kernel), { assistant: "upfront", roomAgent: "on_demand" })
  assert.deepEqual(await service.read(kernel), { assistant: "on_demand", roomAgent: "upfront" })
  assert.deepEqual(await service.read(kernel), { assistant: "upfront", roomAgent: "on_demand" })
  assert.deepEqual(asked[0], { GetUserConfig: null })
})

test("write sets the exact user config key and reads back what the kernel saved", async () => {
  const sent: KernelRequest[] = []
  let assistant = "upfront"
  let roomAgent = "on_demand"
  const service = startKernelToolLoading(async (_kernel, request) => {
    sent.push(request)
    if ("SetUserConfigValue" in request) {
      const { path, value } = request.SetUserConfigValue as { path: string; value: string }
      if (path === assistantToolLoadingPath) assistant = value
      if (path === roomAgentToolLoadingPath) roomAgent = value
      return { UserConfigUpdated: { path } }
    }
    return { UserConfig: { config: { agents: { assistant_tool_loading: assistant, room_agent_tool_loading: roomAgent } } } }
  })
  assert.equal(await service.write(kernel, "assistant", "on_demand"), "on_demand")
  assert.equal(await service.write(kernel, "roomAgent", "upfront"), "upfront")
  assert.deepEqual(sent, [
    { SetUserConfigValue: { path: assistantToolLoadingPath, value: "on_demand" } }, { GetUserConfig: null },
    { SetUserConfigValue: { path: roomAgentToolLoadingPath, value: "upfront" } }, { GetUserConfig: null },
  ])
})

test("missing settings or an unconfirmed write rejects cleanly", async () => {
  await assert.rejects(startKernelToolLoading(async () => ({ Error: { code: "x" } })).read(kernel), /did not answer with its settings/)
  await assert.rejects(startKernelToolLoading(async () => ({})).write(kernel, "assistant", "on_demand"), /did not confirm/)
  await assert.rejects(startKernelToolLoading(async () => { throw new Error("unsupported user config key") }).write(kernel, "roomAgent", "upfront"), /unsupported user config key/)
})

test("cached settings keep only valid modes", () => {
  assert.equal(assistantToolLoadingResource.sanitize("on_demand"), "on_demand")
  assert.equal(assistantToolLoadingResource.sanitize("upfront"), "upfront")
  assert.equal(assistantToolLoadingResource.sanitize("bogus"), undefined)
  assert.equal(roomAgentToolLoadingResource.sanitize("upfront"), "upfront")
  assert.equal(roomAgentToolLoadingResource.sanitize("on_demand"), "on_demand")
  assert.equal(roomAgentToolLoadingResource.sanitize(null), undefined)
})

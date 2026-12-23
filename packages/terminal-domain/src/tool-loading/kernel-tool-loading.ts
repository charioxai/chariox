// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel owns how Assistant and Room agent runs load their Chariox runtime tools: ready upfront or loaded as needed.
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { defineResource, noParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const assistantToolLoadingPath = "agents.assistant_tool_loading"
export const roomAgentToolLoadingPath = "agents.room_agent_tool_loading"

export type ToolLoadingMode = "upfront" | "on_demand"
export type ToolLoadingTarget = "assistant" | "roomAgent"

export interface ToolLoadingSettings {
  readonly assistant: ToolLoadingMode
  readonly roomAgent: ToolLoadingMode
}

export const defaultToolLoadingSettings: ToolLoadingSettings = {
  assistant: "upfront",
  roomAgent: "on_demand",
}

const modeOf = (value: unknown): ToolLoadingMode | undefined => value === "upfront" || value === "on_demand" ? value : undefined

export const kernelCanReadToolLoading = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected"

export const assistantToolLoadingResource = defineResource<ToolLoadingMode, undefined>({
  name: assistantToolLoadingPath, scope: "kernel", params: noParams,
  cache: "persist", maxBytes: 1024, schema: 1, revision: "kernel-poll", feed: null, owners: ["settings"],
  sanitize: modeOf, merge: mergeValue,
})

export const roomAgentToolLoadingResource = defineResource<ToolLoadingMode, undefined>({
  name: roomAgentToolLoadingPath, scope: "kernel", params: noParams,
  cache: "persist", maxBytes: 1024, schema: 1, revision: "kernel-poll", feed: null, owners: ["settings"],
  sanitize: modeOf, merge: mergeValue,
})

export interface KernelToolLoading {
  supports(kernelId: KernelId): Promise<boolean>
  read(kernelId: KernelId): Promise<ToolLoadingSettings>
  write(kernelId: KernelId, target: ToolLoadingTarget, mode: ToolLoadingMode): Promise<ToolLoadingMode>
}

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

const pathFor = (target: ToolLoadingTarget): string => target === "assistant" ? assistantToolLoadingPath : roomAgentToolLoadingPath

const schemaSupports = (reply: Record<string, unknown>): boolean => {
  const entries = (reply.UserConfigSchema as { entries?: unknown } | undefined)?.entries
  if (!Array.isArray(entries)) return false
  const paths = new Set(entries.map(entry => (entry && typeof entry === "object" ? (entry as { path?: unknown }).path : undefined)).filter((path): path is string => typeof path === "string"))
  return paths.has(assistantToolLoadingPath) && paths.has(roomAgentToolLoadingPath)
}

/** A kernel that names no choice loads Assistant tools upfront and Room agent tools on demand. */
const settingsIn = (reply: Record<string, unknown>): ToolLoadingSettings => {
  const config = (reply.UserConfig as { config?: { agents?: { assistant_tool_loading?: unknown; room_agent_tool_loading?: unknown } } } | undefined)?.config
  if (!config) throw new Error("The machine did not answer with its settings.")
  return {
    assistant: modeOf(config.agents?.assistant_tool_loading) ?? defaultToolLoadingSettings.assistant,
    roomAgent: modeOf(config.agents?.room_agent_tool_loading) ?? defaultToolLoadingSettings.roomAgent,
  }
}

export function startKernelToolLoading(request: Request): KernelToolLoading {
  return {
    supports: async kernelId => schemaSupports(await request(kernelId, { GetUserConfigSchema: null })),
    read: async kernelId => settingsIn(await request(kernelId, { GetUserConfig: null })),
    async write(kernelId, target, mode) {
      const reply = await request(kernelId, { SetUserConfigValue: { path: pathFor(target), value: mode } })
      if (!("UserConfigUpdated" in reply)) throw new Error("The machine did not confirm the setting.")
      const confirmed = settingsIn(await request(kernelId, { GetUserConfig: null }))
      return confirmed[target]
    },
  }
}

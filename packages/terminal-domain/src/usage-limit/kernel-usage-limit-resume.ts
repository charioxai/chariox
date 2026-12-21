// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel owns what happens when an agent hits a provider usage limit: ask the person, or resume when usage is back.
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { defineResource, noParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const usageLimitResumePath = "agents.usage_limit_resume"
/** The first local protocol whose kernel keeps usage-limit stops and takes this setting; an older one refuses the key. */
export const usageLimitResumeMinimumProtocolVersion = 1011
export const kernelSupportsUsageLimitResume = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= usageLimitResumeMinimumProtocolVersion
export type UsageLimitResume = "ask" | "automatic"

const choiceOf = (value: unknown): UsageLimitResume | undefined => value === "ask" || value === "automatic" ? value : undefined

export const usageLimitResumeResource = defineResource<UsageLimitResume, undefined>({
  name: "agents.usage_limit_resume", scope: "kernel", params: noParams,
  cache: "persist", maxBytes: 1024, schema: 1, revision: "kernel-poll", feed: null, owners: ["settings"],
  sanitize: choiceOf, merge: mergeValue,
})

export interface KernelUsageLimitResume {
  read(kernelId: KernelId): Promise<UsageLimitResume>
  write(kernelId: KernelId, choice: UsageLimitResume): Promise<UsageLimitResume>
}

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

/** A kernel that names no choice asks. */
const choiceIn = (reply: Record<string, unknown>): UsageLimitResume => {
  const config = (reply.UserConfig as { config?: { agents?: { usage_limit_resume?: unknown } } } | undefined)?.config
  if (!config) throw new Error("The machine did not answer with its settings.")
  return choiceOf(config.agents?.usage_limit_resume) ?? "ask"
}

export function startKernelUsageLimitResume(request: Request): KernelUsageLimitResume {
  return {
    read: async kernelId => choiceIn(await request(kernelId, { GetUserConfig: null })),
    async write(kernelId, choice) {
      const reply = await request(kernelId, { SetUserConfigValue: { path: usageLimitResumePath, value: choice } })
      if (!("UserConfigUpdated" in reply)) throw new Error("The machine did not confirm the setting.")
      return choiceIn(await request(kernelId, { GetUserConfig: null }))
    },
  }
}

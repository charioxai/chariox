// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel owns whether Browser and screen video may be H.264, the codec that can use Cisco's OpenH264.
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { defineResource, noParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const browserH264Path = "browser.h264"
/** The first local protocol whose kernel takes this setting; an older one refuses the key. */
export const browserH264MinimumProtocolVersion = 1043
export const kernelSupportsBrowserH264 = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= browserH264MinimumProtocolVersion

export const browserH264Resource = defineResource<boolean, undefined>({
  name: "browser.video_codec", scope: "kernel", params: noParams,
  cache: "persist", maxBytes: 1024, schema: 1, revision: "kernel-poll", feed: null, owners: ["settings"],
  sanitize: value => typeof value === "boolean" ? value : undefined, merge: mergeValue,
})

export interface KernelBrowserH264 {
  read(kernelId: KernelId): Promise<boolean>
  write(kernelId: KernelId, on: boolean): Promise<boolean>
}

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>

export function startKernelBrowserH264(request: Request): KernelBrowserH264 {
  const read = async (kernelId: KernelId): Promise<boolean> => {
    const reply = await request(kernelId, { GetUserConfig: null })
    const on = (reply.UserConfig as { config?: { browser?: { h264?: unknown } } } | undefined)?.config?.browser?.h264
    if (typeof on !== "boolean") throw new Error("The machine did not answer with its video setting.")
    return on
  }
  return {
    read,
    async write(kernelId, on) {
      const reply = await request(kernelId, { SetUserConfigValue: { path: browserH264Path, value: String(on) } })
      if (!("UserConfigUpdated" in reply)) throw new Error("The machine did not confirm the setting.")
      return read(kernelId)
    },
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel owns the permission to offload jobs and use other machines without asking, its daily budget, and the Settings default remote-job policy.
import type { KernelId, KernelRequest } from "../platform/kernel-link.js"
import { defineResource, noParams } from "../data/resource.js"
import { mergeValue } from "../data/merge.js"
import type { OutlineKernel } from "../navigator/outline.js"
import { isOffloadPolicy, type OffloadPolicy } from "../room/remote-jobs.js"

export const offloadWithoutAskingPath = "agents.offload_without_asking"
export const offloadDefaultPolicyPath = "agents.offload_default_policy"
/** The first local protocol whose kernel takes the limits (Landing 14); an older one refuses their keys. */
export const offloadLimitsMinimumProtocolVersion = 1015
/** The first local protocol whose kernel supports the Settings-level default remote-job policy. */
export const offloadDefaultPolicyMinimumProtocolVersion = 1042
export const kernelSupportsOffloadLimits = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= offloadLimitsMinimumProtocolVersion
export const kernelSupportsOffloadDefaultPolicy = (kernel: OutlineKernel): boolean => kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= offloadDefaultPolicyMinimumProtocolVersion

/** The owner's setting as the kernel holds it. Any machine size and number fit while the day's cost stays within the budget. */
export interface OffloadSetting {
  readonly enabled: boolean
  /** What they may cost per UTC day, in millionths of the account's currency; null is the account's own daily limit. */
  readonly dailyCapMicros: number | null
  /** Default remote-job policy inherited by projects, Rooms, and agents without an explicit override. */
  readonly defaultPolicy: OffloadPolicy
}

/** The setting as a kernel last confirmed it, and which optional keys that kernel supports. */
export interface ConfirmedOffloadSetting extends OffloadSetting {
  readonly limits: boolean
  readonly defaultPolicySupported: boolean
}

/**
 * Whether Settings shows the limits: only while agents may go ahead without asking, on a kernel that takes them. While the
 * kernel is being reached again, the last confirmed answer decides.
 */
export function offloadLimitsShown(kernel: OutlineKernel, setting: ConfirmedOffloadSetting): boolean {
  return setting.enabled && (kernel.connectivity.state === "connected" ? kernelSupportsOffloadLimits(kernel) : setting.limits)
}

/**
 * Whether Settings shows the Settings-level default remote-job policy row. While the kernel is being reached again,
 * the last confirmed answer decides.
 */
export function offloadDefaultPolicyShown(kernel: OutlineKernel, setting: ConfirmedOffloadSetting): boolean {
  return kernel.connectivity.state === "connected" ? kernelSupportsOffloadDefaultPolicy(kernel) : setting.defaultPolicySupported
}

/** One change to the setting; a null budget goes back to the account's daily limit. */
export type OffloadChange =
  | { readonly key: "enabled"; readonly value: boolean }
  | { readonly key: "dailyCapMicros"; readonly value: number | null }
  | { readonly key: "defaultPolicy"; readonly value: OffloadPolicy }

/** A client-observed save phase. This is not a kernel error code or a durability receipt. */
export class OffloadSettingError extends Error {
  constructor(readonly phase: "not_sent" | "unknown" | "acknowledged", cause: unknown) {
    super(cause instanceof Error ? cause.message : String(cause), { cause })
    this.name = "OffloadSettingError"
  }
}

const paths: Readonly<Record<OffloadChange["key"], string>> = {
  enabled: offloadWithoutAskingPath,
  dailyCapMicros: "agents.offload_daily_cap_micros",
  defaultPolicy: offloadDefaultPolicyPath,
}

const count = (value: unknown): number | null => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null

function settingOf(agents: Record<string, unknown>): OffloadSetting {
  return {
    enabled: agents.offload_without_asking === true,
    dailyCapMicros: count(agents.offload_daily_cap_micros),
    defaultPolicy: isOffloadPolicy(agents.offload_default_policy) ? agents.offload_default_policy : "off",
  }
}

function isConfirmedSetting(value: unknown): value is ConfirmedOffloadSetting {
  if (value === null || typeof value !== "object") return false
  const setting = value as Record<string, unknown>
  return typeof setting.enabled === "boolean"
    && typeof setting.limits === "boolean"
    && typeof setting.defaultPolicySupported === "boolean"
    && isOffloadPolicy(setting.defaultPolicy)
    && (setting.dailyCapMicros === null || count(setting.dailyCapMicros) !== null)
}

export const offloadWithoutAskingResource = defineResource<ConfirmedOffloadSetting, undefined>({
  name: "agents.offload_without_asking", scope: "kernel", params: noParams,
  cache: "persist", maxBytes: 4096, schema: 5, revision: "kernel-poll", feed: null, owners: ["settings"],
  sanitize: value => isConfirmedSetting(value) ? {
    enabled: value.enabled,
    dailyCapMicros: value.dailyCapMicros,
    defaultPolicy: value.defaultPolicy,
    limits: value.limits,
    defaultPolicySupported: value.defaultPolicySupported,
  } : undefined,
  merge: mergeValue,
})

export interface KernelMachineAcquisition {
  /** The kernel's own reading of the account's limits (`MachineAcquisition limits`). A read that fails rejects, so a reader keeps what it last knew. */
  accountLimits(kernelId: KernelId): Promise<Record<string, unknown>>
  offloadSetting(kernelId: KernelId): Promise<OffloadSetting>
  /** Announces the confirmed read immediately before GetUserConfig; the observer is client-local. */
  changeOffload(kernelId: KernelId, change: OffloadChange, onRead?: () => void): Promise<OffloadSetting>
}

type Request = (kernelId: KernelId, request: KernelRequest) => Promise<Record<string, unknown>>
/** Resolves when the kernel's link can carry an action; rejects with the words to show when it certainly cannot. */
type WhenReady = (kernelId: KernelId) => Promise<void>

const settingIn = (reply: Record<string, unknown>): OffloadSetting => {
  const config = (reply.UserConfig as { config?: { agents?: Record<string, unknown> } } | undefined)?.config
  if (!config) throw new Error("The machine did not answer with its settings.")
  return settingOf(config.agents ?? {})
}

/** A change the owner makes while the kernel is being reached again waits for it and is sent once. */
export function startKernelMachineAcquisition(request: Request, whenReady: WhenReady): KernelMachineAcquisition {
  return {
    accountLimits: kernelId => request(kernelId, { MachineAcquisition: { action: "limits" } }),
    offloadSetting: async kernelId => settingIn(await request(kernelId, { GetUserConfig: null })),
    async changeOffload(kernelId, change, onRead) {
      try { await whenReady(kernelId) } catch (error) { throw new OffloadSettingError("not_sent", error) }
      const path = paths[change.key]
      const value = change.value === null ? null : String(change.value)
      let reply: Record<string, unknown>
      try {
        reply = await request(kernelId, value === null ? { UnsetUserConfigValue: { path } } : { SetUserConfigValue: { path, value } })
      } catch (error) {
        if (typeof error === "object" && error !== null && "code" in error && error.code === "config_published_durability_unconfirmed") throw error
        // A transport error, including a server I/O reply, can follow publication.
        throw new OffloadSettingError("unknown", error)
      }
      if (!("UserConfigUpdated" in reply)) throw new OffloadSettingError("unknown", new Error("The machine did not confirm the setting."))
      onRead?.()
      try { return settingIn(await request(kernelId, { GetUserConfig: null })) }
      catch (error) { throw new OffloadSettingError("acknowledged", error) }
    },
  }
}

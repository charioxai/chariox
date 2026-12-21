// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A device row's shared "Apply <setting> to all machines" action (apply-to-all-machines.tsx), sending through the device service.
// The machine whose Settings these are is the selected one and is left out; machines without the device area are skipped without a word.
import type { ReactNode } from "react"
import type { KernelDevice, KernelId } from "@chariox/terminal-domain"

import { useApplyToAllMachines } from "../apply-to-all-machines.js"
import type { DeviceSettingsHost } from "../data/use-device-settings.js"

type DeviceArea = Parameters<DeviceSettingsHost["applyToMachine"]>[0]

export function useApplyDeviceSettingToAll({ host, area, setting, write }: {
  readonly host: DeviceSettingsHost | undefined
  readonly area: DeviceArea
  /** What the row sets, in the person's words ("volume"). */
  readonly setting: string
  /** Sends the row's value to one machine; `kernelId` is that machine. */
  readonly write: (kernelId: KernelId, device: KernelDevice) => Promise<unknown>
}): { readonly offer: () => void; readonly control: ReactNode } {
  return useApplyToAllMachines({
    setting,
    kernels: host?.kernels ?? [],
    appliesOn: kernelId => host?.appliesOn(kernelId) ?? false,
    apply: async kernelId => { await host?.applyToMachine(area, kernelId, device => write(kernelId, device)) },
  })
}

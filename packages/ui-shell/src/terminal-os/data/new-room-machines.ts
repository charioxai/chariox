// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { connectivityLabel, kernelConnectivity, shownKernelIds, type KernelId, type KernelsState } from "@chariox/terminal-domain"

export interface NewRoomMachineChoice {
  readonly value: string
  readonly label: string
  readonly icon: "desktop"
  readonly disabled?: true
  readonly detail?: string
}

/** Machine options for New Room: offered machines are enabled, shown-but-unavailable machines (for example needs-update) appear disabled with their status label. */
export function newRoomMachineChoices(kernels: KernelsState, offered: readonly KernelId[]): readonly NewRoomMachineChoice[] {
  const shown = shownKernelIds(kernels)
  return [...shown, ...offered.filter(id => !shown.includes(id))]
    .flatMap(id => kernels.byId[id] ? [kernels.byId[id]!] : [])
    .map(item => {
      const unavailable = !offered.includes(item.id)
      return {
        value: item.id as string,
        label: item.name,
        icon: "desktop" as const,
        ...unavailable ? { disabled: true as const, detail: connectivityLabel(kernelConnectivity(item)) } : {},
      }
    })
}

/** Whether the selected New Room target kernel currently has a connected link. */
export function newRoomKernelConnected(kernels: KernelsState, kernelId: string): boolean {
  const present = kernels.byId[kernelId]
  return Boolean(present && kernelConnectivity(present).state === "connected")
}

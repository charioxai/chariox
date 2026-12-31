// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { applyKernelRenamed, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { machineNameSet, setMachineNameRequest } from "@chariox/terminal-domain/settings-actions"

/** Row 1032: names one machine over the page's link to it. The kernel keeps the name; every list here shows it at once, ahead of Cloud's next check-in. */
export const renameMachineThrough = (navigator: Pick<Navigator, "requestKernel" | "kernels">) => async (id: KernelId, name: string): Promise<void> => {
  const trimmed = name.trim()
  if (!trimmed) throw new Error("Enter a machine name.")
  const reply = await navigator.requestKernel(id, setMachineNameRequest(trimmed) as never)
  if (!machineNameSet(reply)) throw new Error("The machine did not take the name.")
  navigator.kernels.update(state => applyKernelRenamed(state, id, trimmed))
}

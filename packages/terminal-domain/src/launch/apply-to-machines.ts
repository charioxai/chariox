// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// "Apply to all machines": one change, sent once to every other machine where that setting can exist.
// A machine without the setting is skipped without a word; a machine that fails keeps its own failure, so one never hides another.
import type { KernelId } from "../platform/kernel-link.js"
import type { OutlineKernel } from "../navigator/outline.js"

export type MachineApplyOutcome =
  | { readonly kernel: KernelId; readonly state: "applied" }
  | { readonly kernel: KernelId; readonly state: "skipped" }
  | { readonly kernel: KernelId; readonly state: "failed"; readonly error: unknown }

/** The machines other than `except` that answer now and have the setting (`appliesOn`), each tried once, in the order they are listed. */
export async function applyToMachines(
  kernels: readonly Pick<OutlineKernel, "id" | "connectivity">[],
  except: KernelId | null,
  appliesOn: (kernel: KernelId) => boolean,
  apply: (kernel: KernelId) => Promise<void>,
): Promise<readonly MachineApplyOutcome[]> {
  return Promise.all(kernels.map(async (kernel): Promise<MachineApplyOutcome> => {
    if (kernel.id === except || kernel.connectivity.state !== "connected" || !appliesOn(kernel.id)) return { kernel: kernel.id, state: "skipped" }
    try { await apply(kernel.id); return { kernel: kernel.id, state: "applied" } }
    catch (error) { return { kernel: kernel.id, state: "failed", error } }
  }))
}

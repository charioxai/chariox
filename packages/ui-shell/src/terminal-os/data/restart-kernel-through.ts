// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { restartKernelRequest, type KernelId, type Navigator } from "@chariox/terminal-domain"

/** Row 551: restarts one kernel over the page's link to it; the kernel answers once its hot reload is prepared, or refuses with its reason. */
export const restartKernelThrough = (navigator: Pick<Navigator, "requestKernel">) => async (id: KernelId): Promise<void> => {
  const reply = await navigator.requestKernel(id, restartKernelRequest as never)
  if (!reply || typeof reply !== "object" || !("KernelRestarting" in reply)) throw new Error("The machine did not confirm the restart.")
}

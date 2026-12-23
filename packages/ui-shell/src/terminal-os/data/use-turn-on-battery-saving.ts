// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import type { ActionFailureNotifier } from "./data-context.js"
import { useAction } from "./use-action.js"

/** Answers the question at 20 percent with yes. The machine's own feeds then take the question away and bring the sign. */
export function useTurnOnBatterySaving(navigator: Navigator, notify?: ActionFailureNotifier) {
  return useAction("battery-saving.turn-on", async (kernelId: KernelId) => {
    await navigator.requestKernel(kernelId, { Device: { command: { op: "power", action: "set_battery_saving", enabled: true } } })
  }, { failureMessage: "Couldn’t turn on battery saving", ...(notify ? { notify } : {}) })
}

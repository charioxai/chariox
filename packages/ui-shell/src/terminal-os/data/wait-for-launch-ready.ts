// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { kernelConnectivity, launchOf, type KernelId, type KernelLaunch, type Navigator } from "@chariox/terminal-domain"

/**
 * Waits once for a connected machine's initial launch catalog and defaults to arrive
 * before resolving the first default assistant's provider and model (Row 2580).
 */
export function waitForLaunchReady(
  navigator: Pick<Navigator, "launch" | "kernels" | "warmLaunch">,
  machineId: KernelId,
  timeoutMs = 15_000,
): Promise<KernelLaunch> {
  const ready = (current: KernelLaunch) => current.catalog !== null && current.defaults !== null
  const initial = launchOf(navigator.launch.get(), machineId)
  if (ready(initial)) return Promise.resolve(initial)
  const canWait = () => {
    const entry = navigator.kernels.get().byId[machineId]
    if (!entry) return false
    const state = kernelConnectivity(entry).state
    return state === "connected" || state === "connecting" || state === "reconnecting"
  }
  if (!canWait()) return Promise.resolve(initial)
  navigator.warmLaunch(machineId)
  return new Promise(resolve => {
    let done = false
    const finish = () => {
      if (done) return
      done = true
      clearTimeout(timer)
      stopLaunch()
      stopKernels()
      resolve(launchOf(navigator.launch.get(), machineId))
    }
    const check = () => {
      if (ready(launchOf(navigator.launch.get(), machineId)) || !canWait()) finish()
    }
    const stopLaunch = navigator.launch.subscribe(check)
    const stopKernels = navigator.kernels.subscribe(check)
    const timer = setTimeout(finish, timeoutMs)
    check()
  })
}

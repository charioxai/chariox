// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The platform supplies the timers. One dwell delay for every tooltip, including controls rendered after the shell.

import { sidebarSessionHoverDelay } from "./flyout.js"

export interface TooltipHover<Target> {
  cancel(): void
  schedule(target: Target, isActive: () => boolean): void
}

export function createTooltipHover<Target extends { readonly isConnected: boolean }, Timer>({
  show,
  hide,
  setTimer,
  clearTimer,
}: {
  show(target: Target): void
  hide(): void
  setTimer: (callback: () => void, ms: number) => Timer
  clearTimer: (timer: Timer | undefined) => void
}): TooltipHover<Target> {
  let timer: Timer | undefined
  const cancel = () => {
    clearTimer(timer)
    timer = undefined
  }
  return {
    cancel,
    schedule(target, isActive) {
      cancel()
      hide()
      timer = setTimer(() => {
        timer = undefined
        if (target.isConnected && isActive()) show(target)
      }, sidebarSessionHoverDelay(false))
    },
  }
}

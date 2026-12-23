// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Opening an App from the Extensions window or a Room's Open menu: its view opens in a window of its own, in the
// document that owns the Desk, which is another one when the opening window is popped out.
import { useCallback } from "react"
import type { AppWindowMode, KernelId } from "@chariox/terminal-domain"

import type { AppNavigationRequest } from "../app-deep-links.js"
import type { WindowPopoutAction } from "../window-popout-actions.js"

export function useAppViews(
  changeWindows: (action: WindowPopoutAction) => void,
  selectMachine?: (kernelId: KernelId) => void,
) {
  return useCallback(
    (kernelId: KernelId, installationId: string, name: string, windowMode?: AppWindowMode, navigation?: AppNavigationRequest, roomId?: string) => {
      selectMachine?.(kernelId)
      changeWindows({ kind: "app-view", kernel: kernelId, installationId, name, ...(windowMode ? { windowMode } : {}), ...(navigation ? { navigation } : {}), ...(roomId ? { roomId } : {}) })
    },
    [changeWindows, selectMachine],
  )
}

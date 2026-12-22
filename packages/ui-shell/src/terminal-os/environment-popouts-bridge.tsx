// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect } from "react"
import type { Navigator, OutlineKernel } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"
import { useEnvironmentPopouts } from "./use-environment-popouts.js"

export type EnvironmentPopoutsState = ReturnType<typeof useEnvironmentPopouts>

/** Mounts Project Environment popout/model tracking only when an Environment window or popout exists. */
export const EnvironmentPopoutsBridge = memo(function EnvironmentPopoutsBridge({ navigator, kernels, state, onState }: { readonly navigator: Navigator; readonly kernels: readonly OutlineKernel[]; readonly state: ShellState | null; readonly onState: (next: EnvironmentPopoutsState) => void }) {
  const environment = useEnvironmentPopouts(navigator, kernels, state)
  useLayoutEffect(() => { onState(environment) }, [environment, onState])
  return null
})

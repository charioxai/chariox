// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Gives a shell control the name of the catalogue action it runs (UI plan part C, C.3 "Lint"), as `data-ui-action`, so an agent's
// pointer and ring can find the control the person would use. It draws nothing of its own: the control renders exactly as before.
// `pnpm lint` (the action-control rule) asks every shell button for one, unless its file is listed as the person's own.
import { cloneElement, type ReactElement } from "react"

import type { ShellUiActionName } from "./ui-actions/shell-ui-catalogue.js"

export function ActionControl({ action, children }: { readonly action: ShellUiActionName; readonly children: ReactElement<{ readonly "data-ui-action"?: string }> }) {
  return cloneElement(children, { "data-ui-action": action })
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The rows Appearance and Customize share: a Settings row with its value and trailing slots, and the one
// last-change row with its Undo. Only React: Customize's chunk imports this without reaching the rest of the shell.
import { memo, useSyncExternalStore } from "react"
import { OpenArea } from "../../design-system/OpenArea.js"

import { ActionControl } from "../action-control.js"
import type { LookHost } from "@chariox/ui-web-platform/look-host"
import { lastChangeOf, type LastChange } from "./appearance-last.js"
import "../press-styles.js"

export function useLastChange(look: LookHost): LastChange | null {
  const { subscribe, current } = lastChangeOf(look)
  return useSyncExternalStore(subscribe, current)
}

/** A row of the Settings rows' kind (the Machines row): name and sub text, a value slot and a trailing slot that line up on every row. */
export const AppearanceRow = memo(function AppearanceRow({ name, sub, value, trail, tooltip, ...data }: { readonly name: React.ReactNode; readonly sub: React.ReactNode; readonly value?: React.ReactNode; readonly trail?: React.ReactNode; readonly tooltip?: string } & Record<`data-${string}`, string>) {
  const compact = value === undefined || value === null || value === false
  return <div className={`settings-kernel settings-kernel-management-row appearance-row${compact ? " appearance-row-compact" : ""}`} data-tooltip={tooltip} {...data}>
    <span className="kernel-choice-name"><span>{name}</span><small>{sub}</small></span>
    <span className="appearance-value">{value}</span>
    <span className="appearance-trail">{trail}</span>
  </div>
})

/** The one last-change row with its Undo. */
export const LastChangeRow = memo(function LastChangeRow({ last, look }: { readonly last: LastChange | null; readonly look: LookHost }) {
  if (!last) return null
  const undo = () => void import("./appearance-resets.js").then(resets => resets.undoLast(look, last.undo))
  return <div className="settings-kernel-inventory" data-appearance-last>
    <AppearanceRow name={last.title} sub={`${last.what} · ${last.at}`} trail={<ActionControl action="settings.theme"><OpenArea className="workflow-settings-button" data-action="undo-appearance" onClick={undo}>Undo</OpenArea></ActionControl>} />
  </div>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { MenuChoice } from "../../design-system/MenuChoice.js"
import { memo } from "react"
import { KernelStatusLine } from "../kernel-status.js"
import { kernelStatusSource } from "../data/machine-tree-connectivity.js"
import { MachineRowMenu } from "./row-menu.js"
import type { MachineRow } from "./machine-rows.js"
import { ActionControl } from "../action-control.js"

export const machineDetail = (row: MachineRow) =>
  row.node.children.length > 1 ? `Own · ${row.node.children.length} instances` : "Own"

export const MachineState = memo(function MachineState({ row, waiting }: { readonly row: MachineRow; readonly waiting: number }) {
  if (!waiting) return <KernelStatusLine source={kernelStatusSource(row.node)} />
  return <span className="machines-status"><span className="kernel-status-dot waiting" role="img" aria-label="Waiting"/>
    <span>{row.node.state} · {waiting} waiting</span></span>
})

function RowMenuImpl<Action extends string>({ label, actions, busy, onPick, labels }: {
  readonly label: string
  readonly actions: readonly Action[]
  readonly busy: boolean
  readonly labels?: Readonly<Record<Action, string>>
  readonly onPick: (action: Action) => void
}) {
  if (!actions.length) return <span className="machines-menu-slot" aria-hidden="true"/>
  return <MachineRowMenu label={`Actions for ${label}`}>{close => actions.map(action =>
    <ActionControl key={action} action="machine.action"><MenuChoice key={action} role="menuitem" data-machine-action={action}
      disabled={busy} onClick={() => { close(); onPick(action) }}>{labels?.[action] ?? action[0]!.toUpperCase() + action.slice(1)}</MenuChoice></ActionControl>
  )}</MachineRowMenu>
}

export const RowMenu = memo(RowMenuImpl) as typeof RowMenuImpl

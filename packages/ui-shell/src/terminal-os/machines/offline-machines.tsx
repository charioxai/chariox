// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { OfflineMachine } from "@chariox/terminal-domain"
import { machineName } from "../../ui/machine-name.js"

export interface OfflineRow {
  readonly machineId: string
  readonly name: string
  readonly lastSeenMs: number
}

export function offlineRows(offline: readonly OfflineMachine[], names: ReadonlyMap<string, string>): OfflineRow[] {
  return offline.map(({ machineId, name, lastSeenMs }) => ({
    machineId, name: machineName(names.get(machineId) ?? name), lastSeenMs,
  }))
}

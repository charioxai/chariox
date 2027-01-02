// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Settings > Archived Rooms (approved mock r9): every Room the person archived, on every machine, with Restore. Rows are the Removed
// kernels rows: the Room's name, then machine · project · when it was archived.
import { formatElapsed } from "@chariox/terminal-domain"
import { ToolbarButton } from "../design-system/ToolbarButton.js"

import { ActionControl } from "./action-control.js"
import type { ArchivedRoomRow, useArchivedRooms } from "./data/use-archived-rooms.js"
import { DelayedLoadingMark } from "./programs/files/delayed-loading-mark.js"
import "./press-styles.js"

const week = 7 * 24 * 60 * 60 * 1000

export function archivedWhen(at: number | null, now: number): string | null {
  if (at === null) return null
  return now - at < week ? `archived ${formatElapsed(at, now)} ago` : `archived ${new Date(at).toLocaleDateString(undefined, { month: "short", day: "numeric" })}`
}

export function ArchivedRooms({ archived: { rows, loading, stale, holdReorder, restore } }: { readonly archived: ReturnType<typeof useArchivedRooms> }) {
  const now = Date.now()
  const sub = (row: ArchivedRoomRow) => [row.kernelName, row.projectName ?? "No project", archivedWhen(row.room.archived_at_ms, now)].filter(Boolean).join(" · ")
  return (
    <div className="settings-window" data-archived-rooms>
      <h3 className="settings-window-section" data-owner-view-row>Archived Rooms</h3>
      {stale ? <p className="settings-accounts-note" role="status" data-archived-rooms-stale="true">Offline — showing last known archived Rooms.</p> : null}
      {loading && rows.length === 0 ? (
        <DelayedLoadingMark />
      ) : rows.length === 0 ? (
        <p className="settings-accounts-note" data-archived-rooms-empty>No archived Rooms yet.</p>
      ) : (
        <div
          className="settings-kernel-inventory"
          onPointerDown={() => holdReorder(true)}
          onPointerUp={() => holdReorder(false)}
          onPointerCancel={() => holdReorder(false)}
        >
          {rows.map(row => <div key={`${row.kernelId}/${row.room.id}`} className="settings-kernel settings-kernel-management-row" data-archived-room={row.room.id}>
            <span className="kernel-choice-name"><span>{row.room.alias ?? row.room.id}</span><small>{sub(row)}</small></span>
            <ActionControl action="room.restore">
              <ToolbarButton className="workflow-settings-button" label={`Restore ${(row.room.alias ?? row.room.id)}`} onClick={() => { void restore.run(row) }}>Restore</ToolbarButton>
            </ActionControl>
          </div>)}
        </div>
      )}
    </div>
  )
}

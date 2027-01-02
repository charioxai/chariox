// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { byteLabel } from "./files-format.js"
import { localDay } from "../../local-time.js"
import { Icon } from "../../icon.js"
import { memo, useLayoutEffect, useRef, type ReactNode } from "react"
import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import { ActionControl } from "../../action-control.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { useServiceHistory } from "../use-service-history.js"
import type { EntryContext } from "./files-entry.js"
import { EntryGlyph } from "./files-entry.js"
import { nameOf } from "./file-viewer-shared.js"
import { FolderEmpty } from "./folder-empty.js"
import { useDrawnEntries } from "./use-drawn-entries.js"
import { folderLoading, type FolderRead } from "./use-folders.js"

type Place = { folder: string; active: string | null }
type ListingEntry = NonNullable<FolderRead["listing"]>["entries"][number]
const noEntries: readonly ListingEntry[] = []

const PhoneFileRow = memo(function PhoneFileRow({ entry, selected, dimmed, open, menu }: {
  readonly entry: ListingEntry
  readonly selected: boolean
  readonly dimmed: boolean
  readonly open: (entry: ListingEntry) => void
  readonly menu: (entry: ListingEntry, x: number, y: number) => void
}) {
  return <div className="phone-file-row">
    <ActionControl action="files.entry"><OpenArea data-files-entry={entry.path} data-files-kind={entry.kind} aria-pressed={selected} aria-selected={selected} data-files-dimmed={dimmed ? "" : undefined} onClick={() => open(entry)}><EntryGlyph entry={entry} />
      <span>{entry.name}</span>
      {entry.kind === "file" ? <small>{byteLabel(entry.size)}</small> : entry.modifiedMs !== null && <small>{localDay(entry.modifiedMs)}</small>}
    </OpenArea></ActionControl>
    <ActionControl action="files.entry"><ToolbarButton label={`Actions for ${entry.name}`} onClick={e => menu(entry, e.clientX, e.clientY)}><Icon name="more-vertical" /></ToolbarButton></ActionControl>
  </div>
})

export const PhoneFiles = memo(function PhoneFiles({ folder, active, read, context, viewer, restore }: Place & {
  read: FolderRead; context: EntryContext; viewer: ReactNode; restore: (place: Place) => void
}) {
  const positions = useRef(new Map<string, number>())
  const appliedPlace = useRef<{ folder: string; active: string | null } | null>(null)
  const focusOnReturn = useRef<string | null>(null)
  const list = useRef<HTMLDivElement>(null)
  // Coming back to a place further down needs every row; a folder opened from its top shows its first screen at once.
  const drawn = useDrawnEntries(read.listing?.path ?? null, read.listing?.entries ?? noEntries, entry => (positions.current.get(folder) ?? 0) > 0 || entry.path === focusOnReturn.current)
  // Only fast-tap entry open buttons; row menu buttons read pointer clientX/clientY to position their menu.
  useFastTouchTap(list, !active, "button[data-files-entry]", ".phone-files-list")
  const { back, forward } = useServiceHistory({ folder, active }, (a, b) => a.folder === b.folder && a.active === b.active, place => {
    focusOnReturn.current = place.active ? null : active ?? folder
    restore(place)
  })
  useLayoutEffect(() => {
    if (active || !list.current) {
      appliedPlace.current = { folder, active }
      return
    }
    const prev = appliedPlace.current
    appliedPlace.current = { folder, active }
    const savedTop = positions.current.get(folder) ?? 0
    // Skip writing scrollTop = 0 on initial cold mount or unchanged folder updates to avoid a pre-paint layout flush (Row 1394).
    if (savedTop > 0 || (prev !== null && (prev.folder !== folder || prev.active !== null))) {
      list.current.scrollTop = savedTop
    }
    const path = focusOnReturn.current
    if (path) {
      const row = [...list.current.querySelectorAll<HTMLButtonElement>("[data-files-entry]")].find(button => button.dataset.filesEntry === path)
      if (row) { row.focus({ preventScroll: true }); focusOnReturn.current = null }
    }
  }, [folder, active, read.listing])
  return <div data-phone-files>
    <span hidden data-phone-service-subtitle>{active ?? folder}</span>
    <ActionControl action="files.navigate"><OpenArea hidden data-phone-service-back disabled={!back} onClick={back}>Back</OpenArea></ActionControl>
    <ActionControl action="files.navigate"><OpenArea hidden data-phone-service-forward disabled={!forward} onClick={forward}>Forward</OpenArea></ActionControl>
    <div hidden={!!active} className="phone-files-list" ref={list} onScroll={e => { if (!active) positions.current.set(folder, e.currentTarget.scrollTop) }}>
      {drawn.map(entry => <PhoneFileRow key={entry.path} entry={entry} selected={context.selected.has(entry.path)} dimmed={context.cut.has(entry.path)} open={context.open} menu={context.menu} />)}
      {folderLoading(read) && <DelayedLoadingMark />}
      <FolderEmpty read={read} />
      {!read.listing && read.refusal && <p role="alert">{read.refusal}</p>}
    </div>
    {active && <div className="files-viewer-pane">
      <div className="phone-files-preview-bar" data-phone-files-preview-bar>
        <ActionControl action="files.navigate"><ToolbarButton className="phone-files-preview-back" data-phone-files-preview-back onClick={() => { if (back) back(); else restore({ folder, active: null }) }} label="Back to files"><Icon name="arrow-left" /><span>Back</span></ToolbarButton></ActionControl>
        <span className="phone-files-preview-name" data-phone-files-preview-name title={active}>{nameOf(active)}</span>
      </div>
      {viewer}
    </div>}
  </div>
})

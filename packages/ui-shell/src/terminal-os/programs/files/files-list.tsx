// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useMemo, useState } from "react"
import type { FileEntry } from "@chariox/terminal-domain"
import { DataTable, sortRows, type DataTableColumn, type SortState } from "../../data-table.js"
import { LoadingMark } from "../../loading-mark.js"
import { dateLabel, byteLabel } from "./files-format.js"
import { entryProps, EntryGlyph, type EntryContext } from "./files-entry.js"
import { FolderEmpty } from "./folder-empty.js"
import { useDrawnEntries } from "./use-drawn-entries.js"
import { folderLoading, type FolderRead } from "./use-folders.js"

const fileColumns: readonly DataTableColumn<FileEntry>[] = [
  { key: "name", label: "Name", width: "56%", sort: { value: entry => entry.name } },
  { key: "size", label: "Size", width: "16%", align: "right", numeric: true, sort: { value: entry => entry.kind === "file" ? entry.size : null, defaultDirection: "descending" } },
  { key: "modified", label: "Modified", width: "28%", align: "right", numeric: true, sort: { value: entry => entry.modifiedMs, defaultDirection: "descending" } },
]
const noEntries: readonly FileEntry[] = []
const folderFirst = (entry: FileEntry) => entry.kind === "directory" ? 0 : 1

/** Name, size and modified time, in the shared sortable desktop table. */
export const FilesList = memo(function FilesList({ current, context }: { readonly current: FolderRead; readonly context: EntryContext }) {
  const { listing, refusal } = current
  const [sort, setSort] = useState<SortState>(null)
  const ordered = useMemo(() => listing ? sortRows(listing.entries, sort, fileColumns, { pinGroup: folderFirst }) : noEntries, [listing, sort])
  const drawn = useDrawnEntries(listing?.path ?? null, ordered, entry => context.selected.has(entry.path))
  const order = useMemo(() => ordered.map(entry => entry.path), [ordered])
  return <div className="inventory-table-scroll files-list" role="region" aria-label="Files">
    {listing ? <DataTable
      columns={fileColumns}
      rows={drawn}
      sort={sort}
      onSortChange={setSort}
      empty={<FolderEmpty read={current} />}
      presorted
      renderRow={entry => <tr key={entry.path} {...entryProps(entry, context, order)}><th scope="row"><span className="files-name-cell"><EntryGlyph entry={entry} /><span className="files-name">{entry.name}</span></span></th><td data-align="right" data-numeric="true">{entry.kind === "file" ? byteLabel(entry.size) : "—"}</td><td data-align="right" data-numeric="true">{dateLabel(entry.modifiedMs)}</td></tr>}
    /> : null}
    {folderLoading(current) ? <LoadingMark /> : null}
    {refusal && !listing ? <p className="files-refusal" role="alert">{refusal}</p> : null}
  </div>
})

/** Tiles, as large icons. */
export const FilesIcons = memo(function FilesIcons({ current, context }: { readonly current: FolderRead; readonly context: EntryContext }) {
  const { listing, refusal } = current
  const order = listing?.entries.map(entry => entry.path) ?? []
  const drawn = useDrawnEntries(listing?.path ?? null, listing?.entries ?? noEntries, entry => context.selected.has(entry.path))
  return <div className="files-icons" role="listbox" aria-multiselectable="true" aria-label="Files">
    {drawn.map(entry => <div key={entry.path} role="option" className="files-tile" {...entryProps(entry, context, order)}><EntryGlyph entry={entry} /><span className="files-name">{entry.name}</span></div>)}
    {folderLoading(current) ? <LoadingMark /> : null}
    <FolderEmpty read={current} />
    {refusal && !listing ? <p className="files-refusal" role="alert">{refusal}</p> : null}
  </div>
})

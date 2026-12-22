// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import type { FileEntry } from "@chariox/terminal-domain"

import { Icon } from "../../icon.js"
import { LoadingMark } from "../../loading-mark.js"
import { entryProps, EntryGlyph, type EntryContext } from "./files-entry.js"
import { folderLoading, type FolderRead } from "./use-folders.js"

interface Row { readonly entry: FileEntry; readonly depth: number; readonly open: boolean }

/** The folder tree of the editor view: the root's contents with the opened folders unfolded in place. */
export const FilesTree = memo(function FilesTree({ reads, root, expanded, context }: { readonly reads: ReadonlyMap<string, FolderRead>; readonly root: string; readonly expanded: readonly string[]; readonly context: EntryContext }) {
  const rows: Row[] = []
  const refusals: { readonly after: number; readonly depth: number; readonly text: string }[] = []
  const walk = (folder: string, depth: number) => {
    const read = reads.get(folder)
    if (read?.refusal && !read.listing) refusals.push({ after: rows.length, depth, text: read.refusal })
    for (const entry of read?.listing?.entries ?? []) {
      const unfolded = entry.kind === "directory" && expanded.includes(entry.path)
      rows.push({ entry, depth, open: unfolded })
      if (unfolded) walk(entry.path, depth + 1)
    }
  }
  walk(root, 0)
  const order = rows.map(row => row.entry.path)
  const refusalAt = (index: number) => refusals.filter(refusal => refusal.after === index).map(refusal => <p key={`refusal-${index}`} className="files-refusal" role="alert" style={{ paddingLeft: `${8 + refusal.depth * 14}px` }}>{refusal.text}</p>)
  return <div className="files-tree" role="tree" aria-multiselectable="true" aria-label="Folders">
    {reads.has(root) && folderLoading(reads.get(root)!) ? <LoadingMark /> : null}
    {refusalAt(0)}
    {rows.map((row, index) => <div key={row.entry.path}>
      <div role="treeitem" aria-expanded={row.entry.kind === "directory" ? row.open : undefined} className="files-row files-tree-row" style={{ paddingLeft: `${8 + row.depth * 14}px` }} {...entryProps(row.entry, { ...context, open: () => undefined }, order)}>
        {row.entry.kind === "directory" ? <Icon name="chevron" className={`files-chevron${row.open ? " expanded" : ""}`} /> : <span className="files-chevron-space" />}
        <EntryGlyph entry={row.entry} /><span className="files-name">{row.entry.name}</span>
      </div>
      {refusalAt(index + 1)}
    </div>)}
  </div>
})

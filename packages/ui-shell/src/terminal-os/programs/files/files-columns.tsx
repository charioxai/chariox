// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useMemo, useRef, type ReactNode, type RefObject } from "react"

import { Icon } from "../../icon.js"
import { LoadingMark } from "../../loading-mark.js"
import { entryProps, EntryGlyph, type EntryContext } from "./files-entry.js"
import { parentOf } from "./files-paths.js"
import { folderLoading, type FolderRead } from "./use-folders.js"

const columnStateKey = (path: string, context: EntryContext): string => {
  let key = ""
  for (const entry of context.selected) if (parentOf(entry) === path) key += `s:${entry}\0`
  for (const entry of context.cut) if (parentOf(entry) === path) key += `c:${entry}\0`
  for (const entry of context.drag.dragging) if (parentOf(entry) === path) key += `d:${entry}\0`
  if (context.drag.over && parentOf(context.drag.over) === path) key += `o:${context.drag.over}\0`
  return key
}

const Column = memo(function Column({ path, trail, read, drawn, contextRef }: { readonly path: string; /** The entry the next column continues from. */ readonly trail: string | null; readonly read: FolderRead; readonly drawn: boolean; readonly stateKey: string; readonly contextRef: RefObject<EntryContext> }) {
  const { listing, refusal } = read
  const context = contextRef.current
  const order = useMemo(() => listing?.entries.map(entry => entry.path) ?? [], [listing])
  const delegating = useMemo<EntryContext>(() => ({
    selected: context.selected,
    cut: context.cut,
    pick: (entry, event, list) => contextRef.current.pick(entry, event, list),
    open: entry => contextRef.current.open(entry),
    menu: (entry, x, y) => contextRef.current.menu(entry, x, y),
    drag: {
      dragging: context.drag.dragging,
      over: context.drag.over,
      hint: context.drag.hint,
      start: (entry, event) => contextRef.current.drag.start(entry, event),
      end: () => contextRef.current.drag.end(),
      target: into => ({
        onDragOver: event => contextRef.current.drag.target(into).onDragOver(event),
        onDragLeave: event => contextRef.current.drag.target(into).onDragLeave(event),
        onDrop: event => contextRef.current.drag.target(into).onDrop(event),
      }),
    },
  }), [context.selected, context.cut, context.drag.dragging, context.drag.over, context.drag.hint, contextRef])
  return <div className="files-column" role="listbox" aria-multiselectable="true" aria-label={path} data-files-column={path} tabIndex={0}>
    {drawn && listing?.entries.map(entry => <div key={entry.path} role="option" className={`files-row${trail === entry.path ? " trail" : ""}`} {...entryProps(entry, delegating, order)}><EntryGlyph entry={entry} /><span className="files-name">{entry.name}</span>{entry.kind === "directory" ? <Icon name="chevron" className="files-chevron" /> : null}</div>)}
    {folderLoading(read) ? <LoadingMark /> : null}
    {refusal && !listing ? <p className="files-refusal" role="alert">{refusal}</p> : null}
  </div>
})

const columnWidth = 232, previewWidth = 340

/** One column per folder from the root to the folder shown, and the viewer as the last column when a file is open. */
export const FilesColumns = memo(function FilesColumns({ chain, reads, active, context, viewer, drawn = true }: { readonly chain: readonly string[]; readonly reads: ReadonlyMap<string, FolderRead>; readonly active: string | null; readonly context: EntryContext; readonly viewer: ReactNode; /** False while the window stands without its rows. */ readonly drawn?: boolean }) {
  const folder = chain.at(-1)
  const strip = useRef<HTMLDivElement>(null)
  const contextRef = useRef(context)
  contextRef.current = context
  // The newest column is the one the person works in, so the strip follows it. The last column takes the width that leaves the others whole, so no column is cut at the left edge.
  const follow = () => {
    const element = strip.current
    if (!element || element.closest("[hidden]") || element.clientWidth === 0) return
    const smallest = active ? previewWidth : columnWidth
    const width = `${smallest + ((((element.clientWidth - smallest) % columnWidth) + columnWidth) % columnWidth)}px`
    const last = element.lastElementChild as HTMLElement | null
    for (const child of element.children) {
      const target = child === last ? width : ""
      if ((child as HTMLElement).style.flexBasis !== target) (child as HTMLElement).style.flexBasis = target
    }
    element.scrollLeft = element.scrollWidth
  }
  const followRef = useRef(follow)
  followRef.current = follow
  useLayoutEffect(() => { followRef.current() }, [folder, active])
  useEffect(() => {
    const element = strip.current
    if (!element || typeof ResizeObserver === "undefined") return
    const watch = new ResizeObserver(() => { followRef.current() })
    watch.observe(element)
    return () => watch.disconnect()
  }, [])
  return <div ref={strip} className="files-columns">
    {chain.map((path, index) => <Column key={path} path={path} trail={chain[index + 1] ?? active} read={reads.get(path)!} drawn={drawn} stateKey={columnStateKey(path, context)} contextRef={contextRef} />)}
    {active ? <div className="files-column files-preview">{viewer}</div> : null}
  </div>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type DragEvent, type MouseEvent } from "react"
import type { FileEntry } from "@chariox/terminal-domain"

import { Icon } from "../../icon.js"
import type { EntryDrag } from "./use-files-drag.js"

export type PickEvent = Pick<MouseEvent, "ctrlKey" | "metaKey" | "shiftKey">

/** What an entry in any view can do: the window decides what each means in the view the person is in. */
export interface EntryContext {
  readonly selected: ReadonlySet<string>
  /** Entries on the clipboard for a move; drawn dimmed until they are pasted. */
  readonly cut: ReadonlySet<string>
  /** `order` is the entries as the view lists them, for a Shift range. */
  readonly pick: (entry: FileEntry, event: PickEvent, order: readonly string[]) => void
  readonly open: (entry: FileEntry) => void
  readonly menu: (entry: FileEntry, x: number, y: number) => void
  readonly drag: EntryDrag
}

/** The attributes and handlers every entry carries, whichever view draws it. */
export function entryProps(entry: FileEntry, context: EntryContext, order: readonly string[]) {
  return {
    "data-files-entry": entry.path,
    "data-files-kind": entry.kind,
    "aria-selected": context.selected.has(entry.path),
    "data-files-dimmed": context.cut.has(entry.path) ? "" : undefined,
    "data-files-dragging": context.drag.dragging.has(entry.path) ? "" : undefined,
    "data-files-drop-target": context.drag.over === entry.path ? "" : undefined,
    draggable: entry.kind !== "other",
    onDragStart: (event: DragEvent) => context.drag.start(entry, event),
    onDragEnd: context.drag.end,
    ...(entry.kind === "directory" ? context.drag.target(entry.path) : {}),
    onClick: (event: MouseEvent) => context.pick(entry, event, order),
    onDoubleClick: () => context.open(entry),
    onContextMenu: (event: MouseEvent) => { event.preventDefault(); context.menu(entry, event.clientX, event.clientY) },
  }
}

const extensionOf = (name: string) => name.includes(".") && !name.startsWith(".") || name.lastIndexOf(".") > 0 ? name.slice(name.lastIndexOf(".") + 1, name.lastIndexOf(".") + 5).toUpperCase() : ""

/** The folder icon, or a file's extension in the same small tile. */
export const EntryGlyph = memo(function EntryGlyph({ entry }: { readonly entry: FileEntry }) {
  return entry.kind === "directory" ? <Icon name="folder" className="files-glyph" /> : <span className="files-glyph files-glyph-file" aria-hidden="true">{extensionOf(entry.name)}</span>
})

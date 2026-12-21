// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The drag and drop of one Files window: its entries are dragged to a folder of this or another window, files of the desktop are
// dropped on it, and what is dragged is shown as a ghost of its glyph and name.
import { useEffect, useState, type DragEvent, type RefObject } from "react"
import type { ClipboardItem, FileEntry, KernelId } from "@chariox/terminal-domain"

import { useKeyPlatform } from "../../key-platform.js"

import { activeDrag, decodeEntries, dropMode, droppable, encodeEntries, entriesDragType, setActiveDrag, type DropMode } from "./files-drag.js"

export interface DropTarget {
  readonly onDragOver: (event: DragEvent) => void
  readonly onDragLeave: (event: DragEvent) => void
  readonly onDrop: (event: DragEvent) => void
}

export interface EntryDrag {
  /** The paths of the entries this window is dragging, drawn dimmed until they land. */
  readonly dragging: ReadonlySet<string>
  /** The folder under the pointer while a drag is over this window; it shows that it takes the drop. */
  readonly over: string | null
  start(entry: FileEntry, event: DragEvent): void
  end(): void
  /** What the drop would do, said at the pointer while a drag from another machine is over this window; null otherwise. */
  readonly hint: { readonly label: string; readonly x: number; readonly y: number } | null
  /** What makes an element take drops into `into`; null is the folder the window shows. */
  target(into: string | null): DropTarget
}

export interface FilesDragParams {
  readonly kernelId: KernelId
  /** The machine's name, for what a drop from another machine says. */
  readonly machineName: string
  /** The folder the window shows. */
  readonly folder: string | null
  /** The window's root, for the ghost to take the window's colours from. */
  readonly host: RefObject<HTMLElement | null>
  readonly selection: readonly string[]
  readonly select: (path: string) => void
  readonly items: (paths: readonly string[]) => readonly ClipboardItem[]
  readonly transfer: (items: readonly ClipboardItem[], mode: DropMode, folder: string) => void
  readonly upload: (files: readonly File[], folder: string) => void
}

const carries = (event: DragEvent, type: string) => [...(event.dataTransfer?.types ?? [])].includes(type)

/** The picture the browser takes of the drag: the first entry's glyph and name, and how many there are. It is in the page only for that moment. */
function ghostOf(root: HTMLElement, source: HTMLElement, items: readonly ClipboardItem[]): HTMLElement {
  const ghost = document.createElement("div")
  ghost.className = "files-drag-ghost"
  const glyph = source.querySelector(".files-glyph")?.cloneNode(true)
  if (glyph) ghost.append(glyph)
  const name = document.createElement("span")
  name.className = "files-name"
  name.textContent = items[0]!.name
  ghost.append(name)
  if (items.length > 1) {
    const count = document.createElement("span")
    count.className = "files-drag-count"
    count.textContent = String(items.length)
    ghost.append(count)
  }
  ;(root.closest(".terminal-os") ?? document.body).append(ghost)
  return ghost
}

export function useFilesDrag({ kernelId, machineName, folder, host, selection, select, items, transfer, upload }: FilesDragParams): EntryDrag {
  const [dragging, setDragging] = useState<ReadonlySet<string>>(new Set())
  const [over, setOver] = useState<string | null>(null)
  const [hint, setHint] = useState<EntryDrag["hint"]>(null)
  const platform = useKeyPlatform()
  const end = () => { setActiveDrag(null); setDragging(new Set()); setOver(null); setHint(null) }

  // The entry a drag started from can be gone (a move takes it out of the listing) before the browser says the drag ended.
  useEffect(() => {
    if (dragging.size === 0) return
    document.addEventListener("dragend", end, true)
    document.addEventListener("drop", end, true)
    return () => { document.removeEventListener("dragend", end, true); document.removeEventListener("drop", end, true) }
  }, [dragging])

  const start = (entry: FileEntry, event: DragEvent) => {
    const root = host.current
    const dragged = items(selection.includes(entry.path) ? selection : [entry.path])
    if (!event.dataTransfer || !root || dragged.length === 0) { event.preventDefault(); return }
    if (!selection.includes(entry.path)) select(entry.path)
    event.dataTransfer.effectAllowed = "copyMove"
    event.dataTransfer.setData(entriesDragType, encodeEntries(dragged))
    const ghost = ghostOf(root, event.currentTarget as HTMLElement, dragged)
    event.dataTransfer.setDragImage(ghost, 12, 12)
    setTimeout(() => ghost.remove(), 0)
    setActiveDrag(dragged)
    // Changing the page inside the start of a drag can cancel it in Chromium.
    setTimeout(() => setDragging(new Set(dragged.map(item => item.path))), 0)
  }

  const target = (into: string | null): DropTarget => {
    const to = into ?? folder
    return {
      onDragOver: event => {
        if (to === null || !event.dataTransfer) return
        const own = carries(event, entriesDragType)
        if (!own && !carries(event, "Files")) return
        const mine = activeDrag()
        const mode = dropMode(event, platform)
        if (own && mine && droppable(mine, kernelId, to, mode).length === 0) return
        event.preventDefault()
        event.stopPropagation()
        event.dataTransfer.dropEffect = own ? mode : "copy"
        setOver(to)
        setHint(own && mine && mine.some(item => item.kernelId !== kernelId) ? { label: `${mode === "move" ? "Move" : "Copy"} to ${machineName}`, x: event.clientX, y: event.clientY } : null)
      },
      onDragLeave: event => {
        if (event.currentTarget.contains(event.relatedTarget as Node | null)) return
        setOver(before => before === to ? null : before)
        setHint(null)
      },
      onDrop: event => {
        setOver(null)
        setHint(null)
        const data = event.dataTransfer
        if (to === null || !data) return
        const dropped = carries(event, entriesDragType) ? decodeEntries(data.getData(entriesDragType)) : null
        if (dropped) {
          event.preventDefault()
          event.stopPropagation()
          const mode = dropMode(event, platform)
          const taken = droppable(dropped, kernelId, to, mode)
          if (taken.length > 0) transfer(taken, mode, to)
        } else if (data.files.length > 0) {
          event.preventDefault()
          event.stopPropagation()
          upload([...data.files], to)
        }
      },
    }
  }

  return { dragging, over, hint, start, end, target }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What a drag of files carries from one folder, window or machine to another, and what a drop of it may do.
import type { ClipboardItem, KernelId } from "@chariox/terminal-domain"
import type { KeyPlatform } from "@chariox/terminal-os-model"

import { isWithin, parentOf } from "./files-paths.js"

/** The drag data type that marks a drag of this page's own entries; the files of the desktop travel as `Files`. */
export const entriesDragType = "application/x-chariox-files"

export type DropMode = "move" | "copy"

export const encodeEntries = (items: readonly ClipboardItem[]): string => JSON.stringify(items)

const isItem = (value: unknown): value is ClipboardItem => {
  const item = value as Partial<Record<keyof ClipboardItem, unknown>> | null
  return typeof item === "object" && item !== null && typeof item.kernelId === "string" && typeof item.path === "string" && typeof item.name === "string" && (item.kind === "file" || item.kind === "directory")
}

/** The entries a drop carries; null for data that is not this page's. */
export function decodeEntries(raw: string): readonly ClipboardItem[] | null {
  try {
    const items: unknown = JSON.parse(raw)
    return Array.isArray(items) && items.length > 0 && items.every(isItem) ? items : null
  } catch { return null }
}

/** A drag moves, within a machine and to another; the platform's copy modifier (Option on a Mac, Ctrl elsewhere) makes it a copy. */
export const dropMode = (event: Pick<MouseEvent, "altKey" | "ctrlKey">, platform: KeyPlatform): DropMode => (platform === "mac" ? event.altKey : event.ctrlKey) ? "copy" : "move"

/** The entries the drop does something with: a move to the folder an entry is in changes nothing, and a folder cannot go into itself. */
export const droppable = (items: readonly ClipboardItem[], target: KernelId, folder: string, mode: DropMode): readonly ClipboardItem[] =>
  items.filter(item => !(item.kernelId === target && (isWithin(folder, item.path) || (mode === "move" && parentOf(item.path) === folder))))

// A drag has one pointer, so the page has one: the entries being dragged, known to every window the pointer passes over. The drag data
// itself is only readable at the drop, but a window must say while the pointer is over it whether it would take the drop.
let active: readonly ClipboardItem[] | null = null
export const activeDrag = (): readonly ClipboardItem[] | null => active
export const setActiveDrag = (items: readonly ClipboardItem[] | null): void => { active = items }

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The pages of a text file the viewer holds: a window of at most `maxLoadedPages` neighbouring pages, moved by the viewer's scrolling.
// A file up to 1 MiB is one page; a larger one is read page by page and never whole.
import { useEffect, useRef, useState } from "react"
import type { FileInfo, KernelFiles, TextPage } from "@chariox/terminal-domain"

import { messageOf, textPageBytes, wholeTextBytes, type ViewState } from "./file-viewer-shared.js"

export const pageBytesFor = (size: number) => size <= wholeTextBytes ? wholeTextBytes : textPageBytes

export const maxLoadedPages = 6

/** The rows a page draws, one per piece of a line between its ends: a page that ends inside a line draws that line's piece as a row. */
export const rowsIn = (text: string) => Math.max(1, text.split("\n").length - (text.endsWith("\n") ? 1 : 0))

/**
 * Where a page begins among the file's lines. The kernel cuts a line longer than its look-ahead at a page edge, and a page can be
 * empty, so a page does not hold whole lines: the number of line ends before it says which line it begins in, and `continued`
 * says that line began on an earlier page.
 */
export type PageStart = { readonly lineEnds: number; readonly continued: boolean }
export const firstPageStart: PageStart = { lineEnds: 0, continued: false }

const lineEndsIn = (text: string) => text.split("\n").length - 1

/** Where the page after one that begins at `start` and holds `text` begins. */
export const startAfter = (start: PageStart, text: string): PageStart => ({ lineEnds: start.lineEnds + lineEndsIn(text), continued: text === "" ? start.continued : !text.endsWith("\n") })

/** The number of the first line that begins in a page that begins at `start`. */
export const firstLineBegunAt = (start: PageStart) => start.lineEnds + (start.continued ? 2 : 1)

/** How many lines begin in a page that begins at `start` and holds `text`. */
export function linesBegunIn(start: PageStart, text: string): number {
  const pieces = lineEndsIn(text) + (text !== "" && !text.endsWith("\n") ? 1 : 0)
  return pieces - (start.continued && text !== "" ? 1 : 0)
}

export type PagedText = {
  /** The pages held, next to each other, in file order. */
  readonly pages: readonly TextPage[]
  /** The pages of the whole file. */
  readonly total: number
  readonly state: ViewState
  /** The kernel's words for a read that failed; the pages held stay. */
  readonly error: string | null
  /** Reads the page after the last held; false when there is none or a read is running. */
  next(): boolean
  /** Reads the page before the first held; false when there is none or a read is running. */
  previous(): boolean
  /** Forgets a failed read's words, as a read that starts does: the pages held stay. */
  clearError(): void
  /** Holds the first page alone, whatever was held. */
  first(): void
  /** Holds the last page alone, whatever was held. */
  last(): void
  /** Where page `index` begins among the file's lines, once pages up to it have been read; undefined before that. */
  startOf(index: number): PageStart | undefined
}

type Held = { readonly pages: readonly TextPage[]; readonly error: string | null }

/** Reads `info`'s file; reads again, keeping the pages in view, whenever `info` is replaced by the watcher's newer one. */
export function usePagedText(files: KernelFiles, path: string, info: FileInfo, firstPage?: TextPage): PagedText {
  const [held, setHeld] = useState<Held>(() => ({ pages: firstPage ? [firstPage] : [], error: null }))
  // The reads below finish after the render that started them; they go by this, not by the render's copy.
  const current = useRef(held)
  // Where each page begins among the lines, learnt as pages are read from the start, so a line is found in whatever pages are held.
  const starts = useRef(new Map<number, PageStart>([[0, firstPageStart]]))
  const running = useRef<AbortController | null>(null)
  const pageBytes = pageBytesFor(info.size)
  const commit = (next: Held) => { current.current = next; setHeld(next) }
  const page = (index: number, signal: AbortSignal) => files.textPage(path, info.size, index, pageBytes, signal)

  const learnStarts = (pages: readonly TextPage[]) => {
    for (const each of pages) { const start = starts.current.get(each.index); if (start !== undefined && each.index + 1 < each.pages) starts.current.set(each.index + 1, startAfter(start, each.text)) }
  }

  const clearError = () => { if (current.current.error !== null) commit({ pages: current.current.pages, error: null }) }

  /** One read at a time: a new one cancels the one running, and a cancelled read changes nothing. */
  const start = (read: (signal: AbortSignal) => Promise<readonly TextPage[]>, merge: (loaded: readonly TextPage[], held: readonly TextPage[]) => readonly TextPage[]) => {
    running.current?.abort()
    const controller = running.current = new AbortController()
    clearError()
    read(controller.signal).then(
      loaded => { if (!controller.signal.aborted) { running.current = null; const pages = merge(loaded, current.current.pages); learnStarts(pages); commit({ pages, error: null }) } },
      (error: unknown) => { if (!controller.signal.aborted) { running.current = null; commit({ pages: current.current.pages, error: messageOf(error) }) } },
    )
  }

  useEffect(() => {
    starts.current = new Map([[0, firstPageStart]])
    if (firstPage) { learnStarts([firstPage]); return }
    const total = Math.max(1, Math.ceil(info.size / pageBytes))
    const wanted = [...new Set(current.current.pages.map(each => Math.min(each.index, total - 1)))]
    start(signal => Promise.all((wanted.length > 0 ? wanted : [0]).map(index => page(index, signal))), loaded => loaded)
  }, [info])
  useEffect(() => () => running.current?.abort(), [])

  const total = held.pages.at(-1)?.pages ?? 1
  return {
    pages: held.pages,
    total,
    state: held.error !== null ? "error" : held.pages.length === 0 ? "loading" : "ready",
    error: held.error,
    next: () => {
      const last = current.current.pages.at(-1)
      if (running.current || !last || last.index + 1 >= last.pages) return false
      start(async signal => [await page(last.index + 1, signal)], (loaded, pages) => [...pages, ...loaded].slice(-maxLoadedPages))
      return true
    },
    previous: () => {
      const first = current.current.pages[0]
      if (running.current || !first || first.index === 0) return false
      start(async signal => [await page(first.index - 1, signal)], (loaded, pages) => [...loaded, ...pages].slice(0, maxLoadedPages))
      return true
    },
    clearError,
    first: () => start(async signal => [await page(0, signal)], loaded => loaded),
    last: () => start(async signal => [await page(total - 1, signal)], loaded => loaded),
    startOf: index => starts.current.get(index),
  }
}

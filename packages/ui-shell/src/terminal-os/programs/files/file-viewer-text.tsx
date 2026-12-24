// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The text of a file as pages in one scrolling element: the next page is read near the bottom, the previous one at the top, and
// the pages the person left far behind are let go. Syntax colours come from the lazy highlighter the transcript's code uses.
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react"
import type { FileInfo, KernelFiles, TextPage } from "@chariox/terminal-domain"

import { ActionControl } from "../../action-control.js"
import { cachedHighlight, codeHighlightKey, highlightLanguage, requestHighlight } from "../../../markdown/code-highlight.js"
import { Icon } from "../../icon.js"
import { useFilesEnvCommands } from "../../ui-actions/files-env-commands.js"
import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import { byteLabel } from "./files-format.js"
import { useReportState, type ViewState } from "./file-viewer-shared.js"
import type { ShownLine } from "./files-state.js"
import { firstLineBegunAt, linesBegunIn, rowsIn, usePagedText, type PageStart, type PagedText } from "./use-paged-text.js"

/** The highlighter takes at most 120 000 characters of input; a chunk stays well under that, so every line gets its colours. */
const chunkChars = 40_000
const nearTopPx = 40
const nearBottomPx = 200

/** `text` cut into pieces of whole lines of about `chunkChars`; a longer line is a piece of its own. */
export function chunksOf(text: string): readonly string[] {
  const chunks: string[] = []
  for (let start = 0; start < text.length;) {
    let end = Math.min(start + chunkChars, text.length)
    if (end < text.length) {
      const newline = text.lastIndexOf("\n", end - 1)
      end = newline > start ? newline + 1 : text.indexOf("\n", end) + 1 || text.length
    }
    chunks.push(text.slice(start, end))
    start = end
  }
  return chunks
}

const escapeHtml = (text: string) => text.replace(/[&<>]/g, character => character === "&" ? "&amp;" : character === "<" ? "&lt;" : "&gt;")

// The lazy renderer writes the coloured markup into the element by its key and React keeps it, as it sets the same markup on
// its next render (the transcript's math does the same); until then the plain text shows.
const TextChunk = memo(function TextChunk({ text, language }: { readonly text: string; readonly language: string | null }) {
  const key = language === null ? null : codeHighlightKey(text, language)
  const cached = key === null ? undefined : cachedHighlight(key)
  useEffect(() => { if (key !== null && language !== null && cachedHighlight(key) === undefined) requestHighlight(key, text, language) }, [key])
  const html = key === null ? "" : typeof cached === "string" ? cached : escapeHtml(text)
  const markup = useMemo(() => ({ __html: html }), [html])
  if (key === null) return <code>{text}</code>
  return <code data-code-key={key} data-code-highlight={typeof cached === "string" ? "done" : cached === null ? "none" : "pending"} dangerouslySetInnerHTML={markup} />
})

const TextPageBlock = memo(function TextPageBlock({ page, language }: { readonly page: TextPage; readonly language: string | null }) {
  const chunks = useMemo(() => chunksOf(page.text), [page.text])
  return <div data-files-text-page={page.index}>{chunks.map((chunk, index) => <TextChunk key={index} text={chunk} language={language} />)}</div>
})

const pageIndexOf = (element: Element) => Number((element as HTMLElement).dataset.filesTextPage)

/** First DOM text position of logical line `lineIndex` (0-based within `block`), walking across chunks and highlight spans. */
function lineStartIn(block: HTMLElement, lineIndex: number): { readonly node: Text; readonly offset: number } | null {
  let seen = 0
  let found: { readonly node: Text; readonly offset: number } | null = null
  const walk = (parent: Node): boolean => {
    for (let child = parent.firstChild; child !== null; child = child.nextSibling) {
      if (child.nodeType === 3) {
        const text = child as Text
        const value = text.data
        if (seen === lineIndex) {
          if (value.length > 0) { found = { node: text, offset: 0 }; return true }
          continue
        }
        let at = -1
        while ((at = value.indexOf("\n", at + 1)) !== -1) {
          seen += 1
          if (seen === lineIndex) {
            if (at + 1 < value.length) { found = { node: text, offset: at + 1 }; return true }
            break
          }
        }
      } else if (child.firstChild !== null && walk(child)) {
        return true
      }
    }
    return false
  }
  walk(block)
  return found
}

/** Rendered vertical offset (px from top of `block`) for logical line `lineIndex` when wrapping is enabled; `null` when layout is unavailable. */
function wrappedLineOffset(block: HTMLElement, lineIndex: number): number | null {
  if (lineIndex <= 0) return 0
  const start = lineStartIn(block, lineIndex)
  if (!start) return null
  const doc = block.ownerDocument
  if (typeof doc?.createRange !== "function") return null
  const range = doc.createRange()
  const { node, offset } = start
  const char = node.data[offset]
  const code = node.data.charCodeAt(offset)
  const step = char !== "\n" && code >= 0xd800 && code <= 0xdbff && offset + 1 < node.data.length ? 2 : 1
  range.setStart(node, offset)
  range.setEnd(node, Math.min(offset + step, node.data.length))
  const rects = typeof range.getClientRects === "function" ? range.getClientRects() : null
  const rect = (rects && rects.length > 0 ? rects[0] : null) ?? (typeof range.getBoundingClientRect === "function" ? range.getBoundingClientRect() : null)
  if (!rect || rect.height <= 0) return null
  const blockRect = block.getBoundingClientRect()
  if (blockRect.height <= 0 && blockRect.top === 0 && blockRect.bottom === 0) return null
  return Math.max(0, rect.top - blockRect.top)
}
const heightsOf = (scroller: HTMLElement): ReadonlyMap<number, number> => {
  const heights = new Map<number, number>()
  const children = scroller.children
  for (let i = 0; i < children.length; i++) {
    const page = children[i] as HTMLElement
    heights.set(pageIndexOf(page), page.offsetHeight)
  }
  return heights
}
const sumOf = (heights: ReadonlyMap<number, number>, from: number, to: number) => { let sum = 0; for (let index = from; index < to; index++) sum += heights.get(index) ?? 0; return sum }

/** Where line `number` begins in the held pages: its page, before them, after them, past the end of the file, or unknown while where
 * the pages begin is not known (the last page read alone). */
function placeOf(pages: readonly TextPage[], startOf: (index: number) => PageStart | undefined, number: number): { readonly page: TextPage; readonly start: PageStart } | "before" | "after" | "end" | "unknown" {
  const firstStart = startOf(pages[0]!.index)
  if (firstStart === undefined) return "unknown"
  if (number < firstLineBegunAt(firstStart)) return "before"
  for (const page of pages) {
    const start = startOf(page.index)
    if (start === undefined) return "unknown"
    const first = firstLineBegunAt(start)
    if (number >= first && number < first + linesBegunIn(start, page.text)) return { page, start }
  }
  const last = pages.at(-1)!
  return last.index + 1 >= last.pages ? "end" : "after"
}

/** The viewer's line target: none; offered "Go to line N" for a reference; going (paging toward it); reached (shown, once per reference). */
type Seek = { readonly state: "none" } | { readonly state: "offered" | "going"; readonly line: ShownLine } | { readonly state: "reached"; readonly request: number }
const noSeek: Seek = { state: "none" }

export const TextPane = memo(function TextPane({ paged, info, name, language, line = null }: { readonly paged: PagedText; readonly info: FileInfo; readonly name: string; readonly language: string | null; readonly line?: ShownLine | null }) {
  const { pages, total, error } = paged
  const wraps = language === null || language === "markdown"
  const highlight = language === null ? null : highlightLanguage(language)
  const scroller = useRef<HTMLDivElement>(null)
  const layout = useRef<{ readonly first: number; readonly heights: ReadonlyMap<number, number> } | null>(null)
  const wantEnd = useRef(false)
  const [top, setTop] = useState<number | null>(null)
  const [atBottom, setAtBottom] = useState(false)
  const first = pages[0]?.index ?? 0
  const lastLoaded = pages.length > 0 && pages[pages.length - 1]!.index === total - 1

  const syncPosition = (element: HTMLElement, scrollTop = element.scrollTop, scrollHeight = element.scrollHeight, clientHeight = element.clientHeight) => {
    const children = element.children
    for (let i = 0; i < children.length; i++) {
      const each = children[i] as HTMLElement
      if (each.offsetTop + each.offsetHeight > scrollTop) {
        setTop(pageIndexOf(each))
        break
      }
    }
    setAtBottom(scrollHeight - scrollTop - clientHeight <= 2)
  }
  const loadMore = (element: HTMLElement, scrollTop = element.scrollTop, scrollHeight = element.scrollHeight, clientHeight = element.clientHeight) => {
    if (scrollTop < nearTopPx && paged.previous()) return
    if (scrollHeight - scrollTop - clientHeight < nearBottomPx) paged.next()
  }
  const onScroll = (element: HTMLElement) => {
    const scrollTop = element.scrollTop, scrollHeight = element.scrollHeight, clientHeight = element.clientHeight
    syncPosition(element, scrollTop, scrollHeight, clientHeight)
    loadMore(element, scrollTop, scrollHeight, clientHeight)
  }

  const [revealTick, setRevealTick] = useState(0)
  // Pages come and go at either end; the text the person is reading stays where it is on the screen.
  useLayoutEffect(() => {
    const element = scroller.current
    if (!element || pages.length === 0) return
    if (error !== null) wantEnd.current = false
    const hiddenAncestor = element.closest<HTMLElement>("[hidden]")
    if (hiddenAncestor) {
      const MO = element.ownerDocument.defaultView?.MutationObserver
      if (typeof MO !== "function") return
      const observer = new MO(() => {
        if (hiddenAncestor.hidden) return
        observer.disconnect()
        setRevealTick(n => n + 1)
      })
      observer.observe(hiddenAncestor, { attributes: true, attributeFilter: ["hidden"] })
      return () => observer.disconnect()
    }
    const heights = heightsOf(element), before = layout.current
    layout.current = { first, heights }
    if (wantEnd.current && lastLoaded) { wantEnd.current = false; element.scrollTop = element.scrollHeight }
    else if (before && pages.some(page => before.heights.has(page.index))) {
      if (first < before.first) element.scrollTop += sumOf(heights, first, before.first)
      else if (first > before.first) element.scrollTop -= sumOf(before.heights, before.first, first)
    }
    syncPosition(element)
  }, [pages, first, lastLoaded, error, revealTick])
  // A wrapped page changes its height with the pane's width (a turned phone, a resized window), so the heights kept for pages that
  // leave the top later are read again. Unwrapped code keeps its height.
  const empty = pages.length === 0
  useLayoutEffect(() => {
    const element = scroller.current, Observer = element?.ownerDocument.defaultView?.ResizeObserver
    if (!wraps || !element || typeof Observer !== "function") return
    const observer = new Observer(() => {
      if (!layout.current || element.clientWidth === 0) return
      const heights = heightsOf(element)
      // A page dropped while the pane was hidden is still to be counted: its height is only in the older reading.
      if (heights.has(layout.current.first)) layout.current = { first: layout.current.first, heights }
    })
    observer.observe(element)
    return () => observer.disconnect()
  }, [wraps, empty])
  // The line a reference named goes a third of the way down the pane, once per request, when a held page has it. Otherwise the pane
  // stays where it is and offers "Go to line N": the person's own paging, which reads on page by page until the line is held and
  // ends at any other action of theirs. Unwrapped code uses uniform line height; wrapped text measures the line's rendered offset.
  // Every state names the reference (its request) it belongs to: once the reference is cleared or replaced, a state of an older one
  // offers nothing, reads nothing and is dropped.
  const [seek, setSeek] = useState<Seek>(noSeek)
  const current = seek.state === "offered" || seek.state === "going" ? (line?.request === seek.line.request ? seek.line : null) : null
  const going = seek.state === "going" && current !== null
  const show = (element: HTMLElement, number: number): boolean => {
    const place = placeOf(pages, paged.startOf, number)
    if (place === "end") element.scrollTop = element.scrollHeight
    else if (typeof place === "object") {
      let block: HTMLElement | undefined
      const children = element.children
      for (let i = 0; i < children.length; i++) {
        const each = children[i] as HTMLElement
        if (pageIndexOf(each) === place.page.index) { block = each; break }
      }
      if (!block) return false
      const lineIndex = number - place.start.lineEnds - 1
      const offsetInBlock = (wraps ? wrappedLineOffset(block, lineIndex) : null) ?? lineIndex * block.offsetHeight / rowsIn(place.page.text)
      element.scrollTop = Math.max(0, block.offsetTop + offsetInBlock - element.clientHeight / 3)
    } else return false
    syncPosition(element)
    return true
  }
  useLayoutEffect(() => {
    const element = scroller.current
    if (!line) { if (seek.state !== "none") setSeek(noSeek); return }
    if (seek.state !== "none" && (seek.state === "reached" ? seek.request : seek.line.request) === line.request) return
    if (!element || pages.length === 0) return
    setSeek(show(element, line.number) ? { state: "reached", request: line.request } : { state: "offered", line })
  }, [line, pages, seek])
  /** One step of going to the line: shows it once held, else reads on (from the first page when the held pages are past it). */
  const goOn = (element: HTMLElement, target: ShownLine) => {
    if (show(element, target.number)) setSeek({ state: "reached", request: target.request })
    else if (placeOf(pages, paged.startOf, target.number) === "after") paged.next()
    else paged.first()
  }
  // A read running (the person's own scrolling asked for it) refuses the next one and brings its page back here.
  useLayoutEffect(() => {
    const element = scroller.current
    if (!going || !element || current === null) return
    if (error !== null) setSeek({ state: "offered", line: current })
    else goOn(element, current)
  }, [pages, error, seek])
  const stopGoing = () => setSeek(held => held.state === "going" ? { state: "offered", line: held.line } : held)
  // A page that does not fill the element cannot be scrolled, so no scroll event would ask for the next one.
  useEffect(() => {
    const element = scroller.current
    if (element && error === null && element.clientHeight > 0 && element.scrollHeight <= element.clientHeight) loadMore(element)
  }, [pages, error])

  const goToEnd = () => {
    stopGoing()
    const element = scroller.current
    if (lastLoaded && element) { element.scrollTop = element.scrollHeight; syncPosition(element); return }
    wantEnd.current = true
    paged.last()
  }
  const onKeyDown = (event: KeyboardEvent) => {
    stopGoing()
    if (event.key !== "End" || event.shiftKey || event.altKey || total < 2) return
    event.preventDefault()
    goToEnd()
  }
  useFilesEnvCommands(scroller, "[data-files-window]", envelope => {
    if (envelope.command.kind !== "filesViewer" || !envelope.command.action) return
    envelope.handled = true
    if (envelope.command.action === "go_to_end") {
      goToEnd()
      envelope.detail = { ...(envelope.detail ?? {}), action: "go_to_end" }
      return
    }
    if (current === null) {
      envelope.code = "no_target_line"
      envelope.message = "No line reference is currently offered in this file viewer."
      return
    }
    paged.clearError()
    setSeek({ state: "going", line: current })
    envelope.detail = { ...(envelope.detail ?? {}), action: "go_to_line", line: current.number }
  })

  if (pages.length === 0) return error === null ? <DelayedLoadingMark /> : <p className="files-viewer-error" role="alert">{error}</p>
  const shown = pages.find(page => page.index === top) ?? pages[0]!
  return <>
    <div ref={scroller} className="files-viewer-text" data-files-text data-files-wrap={wraps ? "true" : undefined} data-files-page={pages[pages.length - 1]!.index} data-files-first-page={first} data-files-pages={total} role="region" aria-label={name} tabIndex={0} onScroll={event => onScroll(event.currentTarget)} onKeyDown={onKeyDown} onWheel={stopGoing} onPointerDown={stopGoing} onTouchStart={stopGoing}>
      {pages.map(page => <TextPageBlock key={page.index} page={page} language={highlight} />)}
    </div>
    {total > 1 || error !== null ? <div className="files-viewer-status">
      {error !== null ? <span role="alert" className="files-viewer-error">{error}</span> : <span data-files-position>{byteLabel(shown.startOffset)} of {byteLabel(info.size)}</span>}
      {current !== null ? <ActionControl action="files.viewer"><ActionButton kind="ghost" compact data-files-goto-line onClick={() => { paged.clearError(); setSeek({ state: "going", line: current }) }}>Go to line {current.number}</ActionButton></ActionControl> : null}
      {total > 1 && !(lastLoaded && atBottom) ? <ActionControl action="files.viewer"><ToolbarButton className="window-action" data-files-goto-end label="Go to end" data-tooltip="Go to end" onClick={goToEnd}><Icon name="down" /></ToolbarButton></ActionControl> : null}
    </div> : null}
  </>
})

/** A text file, read and shown as pages. */
export const TextView = memo(function TextView({ files, path, info, firstPage, name, language, line, onState }: { readonly files: KernelFiles; readonly path: string; readonly info: FileInfo; readonly firstPage: TextPage | undefined; readonly name: string; readonly language: string | null; readonly line: ShownLine | null; readonly onState: (state: ViewState) => void }) {
  const paged = usePagedText(files, path, info, firstPage)
  useReportState(onState, paged.state)
  return <TextPane paged={paged} info={info} name={name} language={language} line={line} />
})

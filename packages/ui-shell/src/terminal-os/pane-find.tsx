// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react"
import { useHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { completePane, PANE_NAVIGATE } from "./use-pane-scroll.js"
import "./press-styles.js"

/** Every place the words appear in the pane's loaded turns, in reading order: the text a person reads, not decorations. */
export function findInTranscript(root: HTMLElement, words: string): Range[] {
  const needle = words.toLowerCase()
  if (!needle) return []
  const doc = root.ownerDocument, ranges: Range[] = []
  const walker = doc.createTreeWalker(root, 4 /* NodeFilter.SHOW_TEXT */)
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const raw = node.nodeValue
    if (!raw || raw.length < needle.length) continue
    const text = raw.toLowerCase()
    let at = text.indexOf(needle)
    if (at < 0) continue
    const parent = node.parentElement
    const hidden = parent?.closest("[aria-hidden='true'], [hidden]")
    if (!parent?.closest(".ap-turn") || hidden && root.contains(hidden)) continue
    for (; at >= 0; at = text.indexOf(needle, at + needle.length)) {
      const range = doc.createRange()
      range.setStart(node, at)
      range.setEnd(node, at + needle.length)
      ranges.push(range)
    }
  }
  return ranges
}

// Added at the first search: with these rules in the page, the browser gives every element a style of its own for each highlight.
const paneFindStyles = `
.terminal-os ::highlight(pane-find) { background-color: var(--accent-soft); }
.terminal-os ::highlight(pane-find-current) { background-color: color-mix(in srgb, var(--accent) 45%, var(--accent-soft)); }
.terminal-os .pane-find-count { min-width: 6ch; text-align: right; }
`

// The page has one highlight registry, so every pane's matches are painted through one pair of highlights.
const painted = new Map<object, { readonly ranges: readonly Range[]; readonly current: Range | undefined }>()
function paint(view: Window, owner: object, found: { readonly ranges: readonly Range[]; readonly current: Range | undefined } | null) {
  if (found) painted.set(owner, found)
  else painted.delete(owner)
  const registry = (view as unknown as { CSS?: { highlights?: Map<string, unknown> } }).CSS?.highlights
  const Highlight = (view as unknown as { Highlight?: new (...ranges: Range[]) => unknown }).Highlight
  if (!registry || !Highlight) return
  const all = [...painted.values()]
  registry.set("pane-find", new Highlight(...all.flatMap(entry => entry.ranges.filter(range => range !== entry.current))))
  registry.set("pane-find-current", new Highlight(...all.flatMap(entry => entry.current ? [entry.current] : [])))
}

interface Found { readonly ranges: readonly Range[]; readonly current: number; readonly reveal: boolean }
const emptyFound: Found = { ranges: [], current: -1, reveal: false }

/** Find in thread: the field in the pane's header; Enter and Shift+Enter step through the matches, Esc closes it. */
export const PaneFind = memo(function PaneFind({ scroll, request, initialQuery, querySeq, stepRequest, close }: { readonly scroll: RefObject<HTMLElement | null>; readonly request: number; readonly initialQuery?: string; readonly querySeq?: number; readonly stepRequest?: { readonly seq: number; readonly by: 1 | -1 } | null; readonly close: () => void }) {
  useHeadStyle("pane-find", paneFindStyles)
  const input = useRef<HTMLInputElement>(null)
  const owner = useRef({})
  const [words, setWords] = useState(initialQuery ?? "")
  const [found, setFound] = useState<Found>(emptyFound)
  useLayoutEffect(() => { input.current?.focus(); input.current?.select() }, [request])
  useEffect(() => { if (querySeq && initialQuery !== undefined) setWords(initialQuery) }, [querySeq, initialQuery])
  useEffect(() => {
    const root = scroll.current
    if (!root) return
    // Find searches every turn: a pane still drawing its earlier turns draws them now (with the next commit; the observer below searches them).
    completePane(root, false)
  }, [scroll])
  useEffect(() => {
    const root = scroll.current
    const view = root?.ownerDocument.defaultView
    if (!root || !view) return
    if (!words) {
      setFound(previous => previous.ranges.length === 0 && previous.current === -1 && !previous.reveal ? previous : emptyFound)
      return
    }
    setFound(() => {
      const ranges = findInTranscript(root, words)
      if (ranges.length === 0) return emptyFound
      // The first match from where the person is reading, or the last one above it.
      const top = root.getBoundingClientRect().top
      const below = ranges.findIndex(range => typeof range.getBoundingClientRect !== "function" || range.getBoundingClientRect().top >= top)
      return { ranges, current: below >= 0 ? below : ranges.length - 1, reveal: true }
    })
    // Turns loaded later, and replies still being written, are searched as they arrive; the match the person is on stays theirs.
    let timer = 0
    const observer = new view.MutationObserver(() => {
      view.clearTimeout(timer)
      timer = view.setTimeout(() => setFound(previous => {
        const ranges = findInTranscript(root, words), was = previous.ranges[previous.current]
        const same = was ? ranges.findIndex(range => range.startContainer === was.startContainer && range.startOffset === was.startOffset) : -1
        return { ranges, current: same >= 0 ? same : Math.min(previous.current, ranges.length - 1), reveal: false }
      }), 120)
    })
    observer.observe(root, { childList: true, subtree: true, characterData: true })
    return () => { observer.disconnect(); view.clearTimeout(timer) }
  }, [scroll, words])
  useEffect(() => {
    const root = scroll.current, view = root?.ownerDocument.defaultView
    if (!root || !view) return
    const current = found.ranges[found.current]
    paint(view, owner.current, { ranges: found.ranges, current })
    if (found.reveal && current && typeof current.getBoundingClientRect === "function") {
      const at = current.getBoundingClientRect(), box = root.getBoundingClientRect()
      if (at.top < box.top + 24 || at.bottom > box.bottom - 24) {
        const top = root.scrollTop + at.top - box.top - root.clientHeight / 3
        root.dispatchEvent(new view.CustomEvent(PANE_NAVIGATE, { detail: top }))
        root.scrollTop = top
      }
    }
  }, [scroll, found])
  useEffect(() => () => { const view = scroll.current?.ownerDocument.defaultView; if (view) paint(view, owner.current, null) }, [scroll])
  const step = (by: number) => setFound(previous => previous.ranges.length ? { ...previous, current: (previous.current + by + previous.ranges.length) % previous.ranges.length, reveal: true } : previous)
  useEffect(() => { if (stepRequest?.seq) step(stepRequest.by) }, [stepRequest])
  return <label className="command-search pane-find">
    <Icon name="search" />
    <input ref={input} data-pane-find aria-label="Find in thread" placeholder="Find in thread" value={words} onChange={event => setWords(event.target.value)} onKeyDown={event => {
      if (event.key === "Enter") { event.preventDefault(); step(event.shiftKey ? -1 : 1) }
      else if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close() }
    }} />
    <span className="pane-find-count" aria-live="polite" aria-hidden={!words || undefined}>{words ? (found.ranges.length ? `${found.current + 1} of ${found.ranges.length}` : "0 of 0") : ""}</span>
  </label>
})

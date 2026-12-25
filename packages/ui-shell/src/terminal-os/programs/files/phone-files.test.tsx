// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, cleanup, fireEvent, render } from "@testing-library/react"
import type { FileEntry } from "@chariox/terminal-domain"

import { fileViewerStyles } from "./file-viewer-styles.js"
import { phoneFilesStyles } from "./files-styles.js"
import { TextPane } from "./file-viewer-text.js"
import { PhoneFiles } from "./phone-files.js"
import type { EntryContext } from "./files-entry.js"
import type { FolderRead } from "./use-folders.js"

test.afterEach(cleanup)

function emptyContext(): EntryContext {
  return {
    selected: new Set<string>(),
    cut: new Set<string>(),
    pick: () => {},
    open: () => {},
    menu: () => {},
    drag: {
      dragging: new Set<string>(),
      over: null,
      start: () => {},
      end: () => {},
      hint: null,
      target: () => ({ onDragOver: () => {}, onDragLeave: () => {}, onDrop: () => {} }),
    },
  }
}

function folderRead(folder: string, entries: readonly FileEntry[]): FolderRead {
  return {
    listing: { path: folder, entries },
    refusal: null,
  }
}

test("Row 1662: phone file preview renders a visible Back control and active file name bar", () => {
  const folder = "/var/tmp/phone-demo"
  const longName = "very-long-filename-for-row-1662-phone-file-preview-verification-0123456789.txt"
  const activePath = `${folder}/${longName}`
  const restored: Array<{ folder: string; active: string | null }> = []
  const read = folderRead(folder, [
    { path: activePath, name: longName, kind: "file", size: 42, modifiedMs: 1_700_000_000_000, revision: "1", mode: 0o644 },
  ])

  const { container, rerender } = render(
    <PhoneFiles folder={folder} active={null} read={read} context={emptyContext()} viewer={null} restore={place => restored.push(place)} />,
  )

  // Before opening a file, the preview header is absent.
  assert.equal(container.querySelector("[data-phone-files-preview-bar]"), null)

  // Open the file in preview mode.
  rerender(
    <PhoneFiles folder={folder} active={activePath} read={read} context={emptyContext()} viewer={<div data-test-viewer>hello</div>} restore={place => restored.push(place)} />,
  )

  const bar = container.querySelector<HTMLElement>("[data-phone-files-preview-bar]")
  assert.ok(bar, "phone file preview must render a visible header bar")
  assert.equal(bar.hidden, false)

  const backButton = bar.querySelector<HTMLButtonElement>("[data-phone-files-preview-back]")
  assert.ok(backButton, "phone file preview header must render a visible Back button")
  assert.equal(backButton.hidden, false)
  assert.equal(backButton.disabled, false)

  const nameEl = bar.querySelector<HTMLElement>("[data-phone-files-preview-name]")
  assert.ok(nameEl, "phone file preview header must show the active file name")
  assert.equal(nameEl.textContent, longName)
  assert.equal(nameEl.getAttribute("title"), activePath)

  // Tapping Back returns to the folder list.
  fireEvent.click(backButton)
  assert.deepEqual(restored, [{ folder, active: null }])

  // Long filenames must ellipsize inside the header without pushing the Back button away.
  assert.match(phoneFilesStyles, /\.phone-files-preview-bar\s*\{[^}]*display:\s*flex/)
  assert.match(phoneFilesStyles, /\.phone-files-preview-back\s*\{[^}]*flex:\s*0 0 auto/)
  assert.match(phoneFilesStyles, /\.phone-files-preview-name\s*\{[^}]*text-overflow:\s*ellipsis/)
})

test("Row 1662: phone file preview Back works even when opened directly without prior folder history", () => {
  const folder = "/var/tmp/phone-demo"
  const activePath = `${folder}/direct.txt`
  const restored: Array<{ folder: string; active: string | null }> = []
  const read = folderRead(folder, [
    { path: activePath, name: "direct.txt", kind: "file", size: 12, modifiedMs: 1_700_000_000_000, revision: "1", mode: 0o644 },
  ])

  const { container } = render(
    <PhoneFiles folder={folder} active={activePath} read={read} context={emptyContext()} viewer={<div data-test-viewer>direct</div>} restore={place => restored.push(place)} />,
  )

  const backButton = container.querySelector<HTMLButtonElement>("[data-phone-files-preview-back]")
  assert.ok(backButton, "direct phone file preview must still render a visible Back button")
  assert.equal(backButton.disabled, false)

  fireEvent.click(backButton)
  assert.deepEqual(restored, [{ folder, active: null }])
})

test("Row 1662: plain text and Markdown wrap at the edge while code keeps horizontal scroll", () => {
  const info = { path: "/var/tmp/note.txt", kind: "file" as const, size: 120, modifiedMs: 1_700_000_000_000, revision: "1", mode: 0o644 }
  const text = "A very long plain text line that should wrap cleanly inside a phone viewport without running off the right edge.\n"
  const paged = {
    state: "ready" as const,
    pages: [{ index: 0, pages: 1, startOffset: 0, endOffset: text.length, text }],
    total: 1,
    error: null,
    startOf: () => ({ lineEnds: 0, continued: false }),
    previous: () => false,
    next: () => false,
    first: () => {},
    last: () => {},
    clearError: () => {},
  }

  const plain = render(<TextPane paged={paged} info={info} name="note.txt" language={null} />)
  assert.equal(plain.container.querySelector("[data-files-text]")?.getAttribute("data-files-wrap"), "true", "plain text must enable wrapping")
  cleanup()

  const md = render(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/readme.md" }} name="readme.md" language="markdown" />)
  assert.equal(md.container.querySelector("[data-files-text]")?.getAttribute("data-files-wrap"), "true", "Markdown source must enable wrapping")
  cleanup()

  const code = render(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/app.ts" }} name="app.ts" language="typescript" />)
  assert.equal(code.container.querySelector("[data-files-text]")?.getAttribute("data-files-wrap"), null, "code files must keep horizontal scrolling")

  assert.match(fileViewerStyles, /\.files-viewer-text\[data-files-wrap="true"\]\s+code\s*\{[^}]*white-space:\s*pre-wrap/)
  assert.match(fileViewerStyles, /\.files-viewer-text\[data-files-wrap="true"\]\s+code\s*\{[^}]*width:\s*100%/)
})

test("Row 1662: wrapped Markdown and plain-text line references scroll to the line's rendered offset after uneven wrapping", () => {
  const longParagraph = "This is a long Markdown paragraph that wraps across twenty visual lines on a narrow viewport. ".repeat(12)
  const lines = [
    longParagraph,
    "short line 2",
    "short line 3",
    "target line 4",
    "short line 5",
    "short line 6",
    "short line 7",
    "short line 8",
    "short line 9",
    "short line 10",
  ]
  const text = `${lines.join("\n")}\n`
  const info = { path: "/var/tmp/notes.md", kind: "file" as const, size: text.length, modifiedMs: 1_700_000_000_000, revision: "1", mode: 0o644 }
  const paged = {
    state: "ready" as const,
    pages: [{ index: 0, pages: 1, startOffset: 0, endOffset: text.length, text }],
    total: 1,
    error: null,
    startOf: () => ({ lineEnds: 0, continued: false }),
    previous: () => false,
    next: () => false,
    first: () => {},
    last: () => {},
    clearError: () => {},
  }

  // Simulated wrapped geometry: line 1 wraps to 400 px (20 visual rows), lines 2..10 are 20 px each (180 px), total 580 px.
  // Uniform line math would place line 4 at 3 * (580 / 10) = 174 px (still inside line 1!),
  // whereas line 4 actually renders at 400 + 2 * 20 = 440 px below the top of the page block.
  const lineTops = [0, 400, 420, 440, 460, 480, 500, 520, 540, 560]
  const blockViewportTop = 100
  const blockOffsetTop = 12
  const scrollerClientHeight = 180

  const lineIndexForRange = (range: Range): number => {
    const startNode = range.startContainer
    const startOffset = range.startOffset
    const block = (startNode.nodeType === 3 ? startNode.parentElement : startNode as Element)?.closest("[data-files-text-page]")
    if (!block) return 0
    let seen = 0
    let done = false
    const walk = (parent: Node) => {
      for (let child = parent.firstChild; child !== null && !done; child = child.nextSibling) {
        if (child === startNode) {
          const prefix = (child as Text).data.slice(0, startOffset)
          for (let i = 0; i < prefix.length; i++) if (prefix[i] === "\n") seen += 1
          done = true
          return
        }
        if (child.nodeType === 3) {
          const data = (child as Text).data
          for (let i = 0; i < data.length; i++) if (data[i] === "\n") seen += 1
        } else if (child.firstChild !== null) {
          walk(child)
        }
      }
    }
    walk(block)
    return seen
  }

  const RangeProto = document.createRange().constructor.prototype as Range
  const origGetClientRects = RangeProto.getClientRects
  const origGetBoundingClientRect = RangeProto.getBoundingClientRect
  const makeRect = (top: number, height: number): DOMRect => ({
    top,
    bottom: top + height,
    left: 0,
    right: 100,
    width: 100,
    height,
    x: 0,
    y: top,
    toJSON: () => ({}),
  })
  RangeProto.getClientRects = function getClientRects() {
    const idx = lineIndexForRange(this)
    const rect = makeRect(blockViewportTop + (lineTops[idx] ?? 0), 20)
    return [rect] as unknown as DOMRectList
  }
  RangeProto.getBoundingClientRect = function getBoundingClientRect() {
    const idx = lineIndexForRange(this)
    return makeRect(blockViewportTop + (lineTops[idx] ?? 0), 20)
  }

  try {
    const { container, rerender } = render(<TextPane paged={paged} info={info} name="notes.md" language="markdown" line={null} />)
    const scroller = container.querySelector<HTMLElement>("[data-files-text]")!
    const block = container.querySelector<HTMLElement>("[data-files-text-page='0']")!
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: scrollerClientHeight })
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: blockOffsetTop + 580 })
    Object.defineProperty(block, "offsetTop", { configurable: true, value: blockOffsetTop })
    Object.defineProperty(block, "offsetHeight", { configurable: true, value: 580 })
    block.getBoundingClientRect = () => makeRect(blockViewportTop, 580)

    // Jump to line 4 in wrapped Markdown source: expected scrollTop = blockOffsetTop (12) + line4Top (440) - clientHeight/3 (60) = 392.
    rerender(<TextPane paged={paged} info={info} name="notes.md" language="markdown" line={{ number: 4, request: 1 }} />)
    assert.equal(scroller.scrollTop, 392, "wrapped Markdown line reference must scroll to the rendered offset of line 4, not the uniform-line estimate")

    // Jump to line 4 in highlighted Markdown (split across multiple <span> children inside <code>).
    const code = block.querySelector("code")!
    code.innerHTML = lines.map((entry, idx) => `<span style="--hl:#111">${entry}</span>${idx < lines.length - 1 ? "\n" : "\n"}`).join("")
    scroller.scrollTop = 0
    rerender(<TextPane paged={paged} info={info} name="notes.md" language="markdown" line={{ number: 4, request: 2 }} />)
    assert.equal(scroller.scrollTop, 392, "wrapped highlighted Markdown line reference must find line 4 across token spans")

    // Plain text (language={null}) also wraps and scrolls to the rendered offset of the target line.
    cleanup()
    const plainView = render(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/notes.txt" }} name="notes.txt" language={null} line={null} />)
    const plainScroller = plainView.container.querySelector<HTMLElement>("[data-files-text]")!
    const plainBlock = plainView.container.querySelector<HTMLElement>("[data-files-text-page='0']")!
    Object.defineProperty(plainScroller, "clientHeight", { configurable: true, value: scrollerClientHeight })
    Object.defineProperty(plainScroller, "scrollHeight", { configurable: true, value: blockOffsetTop + 580 })
    Object.defineProperty(plainBlock, "offsetTop", { configurable: true, value: blockOffsetTop })
    Object.defineProperty(plainBlock, "offsetHeight", { configurable: true, value: 580 })
    plainBlock.getBoundingClientRect = () => makeRect(blockViewportTop, 580)
    plainView.rerender(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/notes.txt" }} name="notes.txt" language={null} line={{ number: 4, request: 3 }} />)
    assert.equal(plainScroller.scrollTop, 392, "wrapped plain-text line reference must scroll to the rendered offset of line 4")

    // Unwrapped code keeps uniform line height math (blockOffsetTop 12 + 3 * (580 / 10) - 60 = 126).
    cleanup()
    const codeView = render(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/app.ts" }} name="app.ts" language="typescript" line={null} />)
    const codeScroller = codeView.container.querySelector<HTMLElement>("[data-files-text]")!
    const codeBlock = codeView.container.querySelector<HTMLElement>("[data-files-text-page='0']")!
    Object.defineProperty(codeScroller, "clientHeight", { configurable: true, value: scrollerClientHeight })
    Object.defineProperty(codeScroller, "scrollHeight", { configurable: true, value: blockOffsetTop + 580 })
    Object.defineProperty(codeBlock, "offsetTop", { configurable: true, value: blockOffsetTop })
    Object.defineProperty(codeBlock, "offsetHeight", { configurable: true, value: 580 })
    codeBlock.getBoundingClientRect = () => makeRect(blockViewportTop, 580)
    codeView.rerender(<TextPane paged={paged} info={{ ...info, path: "/var/tmp/app.ts" }} name="app.ts" language="typescript" line={{ number: 4, request: 4 }} />)
    assert.equal(codeScroller.scrollTop, 126, "unwrapped code continues to use uniform line height positioning")
  } finally {
    RangeProto.getClientRects = origGetClientRects
    RangeProto.getBoundingClientRect = origGetBoundingClientRect
  }
})

test("Row 1662: after the pane got narrower, dropping the first page of a wrapped text keeps the reading position", () => {
  const view = document.defaultView as unknown as { ResizeObserver?: unknown }
  const original = view.ResizeObserver
  const resized: Array<() => void> = []
  view.ResizeObserver = class { constructor(changed: () => void) { resized.push(changed) } observe() {} disconnect() {} }
  try {
    const page = (index: number) => ({ index, pages: 4, text: `page ${index}\n`, startOffset: index * 10, endOffset: index * 10 + 7 })
    const paged = (indexes: readonly number[]) => ({
      pages: indexes.map(page), total: 4, error: null, startOf: (index: number) => ({ lineEnds: index, continued: false }), previous: () => false, next: () => false, first: () => {}, last: () => {}, clearError: () => {}, state: "ready",
    }) as unknown as Parameters<typeof TextPane>[0]["paged"]
    const info = { path: "/var/tmp/long.txt", size: 40 } as unknown as Parameters<typeof TextPane>[0]["info"]
    const pane = (indexes: readonly number[]) => <TextPane paged={paged(indexes)} info={info} name="long.txt" language={null} line={null} />
    let height = 400
    const { container, rerender } = render(pane([0, 1, 2]))
    const scroller = container.querySelector<HTMLElement>("[data-files-text]")!
    Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 390 })
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 300 })
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 5000 })
    for (const each of container.querySelectorAll("[data-files-text-page]")) Object.defineProperty(each, "offsetHeight", { configurable: true, get: () => height })

    height = 900
    for (const changed of resized) changed()
    scroller.scrollTop = 1500
    rerender(pane([1, 2]))
    assert.equal(scroller.scrollTop, 600, "the dropped page counts with the height it had when it left")
  } finally {
    view.ResizeObserver = original
  }
})

test("Row 1662: a page dropped while the pane was hidden still counts when the pane reports its size before it is drawn again", async () => {
  const view = document.defaultView as unknown as { ResizeObserver?: unknown }
  const original = view.ResizeObserver
  const resized: Array<() => void> = []
  view.ResizeObserver = class { constructor(changed: () => void) { resized.push(changed) } observe() {} disconnect() {} }
  try {
    const page = (index: number) => ({ index, pages: 4, text: `page ${index}\n`, startOffset: index * 10, endOffset: index * 10 + 7 })
    const paged = (indexes: readonly number[]) => ({
      pages: indexes.map(page), total: 4, error: null, startOf: (index: number) => ({ lineEnds: index, continued: false }), previous: () => false, next: () => false, first: () => {}, last: () => {}, clearError: () => {}, state: "ready",
    }) as unknown as Parameters<typeof TextPane>[0]["paged"]
    const info = { path: "/var/tmp/long.txt", size: 40 } as unknown as Parameters<typeof TextPane>[0]["info"]
    const pane = (indexes: readonly number[]) => <TextPane paged={paged(indexes)} info={info} name="long.txt" language={null} line={null} />
    const height = 400
    const { container, rerender } = render(pane([0, 1, 2]))
    const scroller = container.querySelector<HTMLElement>("[data-files-text]")!
    Object.defineProperty(scroller, "clientWidth", { configurable: true, value: 390 })
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 300 })
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 5000 })
    for (const each of container.querySelectorAll("[data-files-text-page]")) Object.defineProperty(each, "offsetHeight", { configurable: true, get: () => height })

    // Reading: the heights of all three pages are kept.
    rerender(pane([0, 1, 2]))
    container.hidden = true
    scroller.scrollTop = 1500
    rerender(pane([1, 2]))
    assert.equal(scroller.scrollTop, 1500, "a hidden pane is left alone")
    container.hidden = false
    for (const changed of resized) changed()
    await act(async () => { await new Promise(done => setTimeout(done, 0)) })
    assert.equal(scroller.scrollTop, 1100, "the page dropped meanwhile counts with its height of 400")
  } finally {
    view.ResizeObserver = original
  }
})

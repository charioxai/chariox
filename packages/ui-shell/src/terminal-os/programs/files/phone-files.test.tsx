// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { cleanup, fireEvent, render } from "@testing-library/react"
import type { FileEntry } from "@chariox/terminal-domain"

import { phoneFilesStyles } from "./files-styles.js"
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

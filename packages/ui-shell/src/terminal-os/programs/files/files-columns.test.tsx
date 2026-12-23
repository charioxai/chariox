// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { FileEntry } from "@chariox/terminal-domain"

import { FilesColumns } from "./files-columns.js"
import { useRowsAfterWindow } from "./use-rows-after-window.js"
import type { EntryContext } from "./files-entry.js"
import type { FolderRead } from "./use-folders.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

const read = (...paths: string[]) => ({ listing: { entries: paths.map(path => ({ path, name: path.split("/").at(-1), kind: "file" }) as unknown as FileEntry) }, refusal: null }) as unknown as FolderRead
const context: EntryContext = { selected: new Set(), cut: new Set(), pick() {}, open() {}, menu() {}, drag: { dragging: new Set(), over: null, hint: null, start() {}, end() {}, target: () => ({ onDragOver() {}, onDragLeave() {}, onDrop() {} }) } as unknown as EntryContext["drag"] }

test("folders read ahead do not hold the first window back: its columns stand first, their rows follow; the next window has them at once", async t => {
  const reads = new Map([["/", read("/home", "/tmp")], ["/home", read("/home/plan.txt")]])
  const Window = ({ folders }: { readonly folders: ReadonlyMap<string, FolderRead> }) => <FilesColumns chain={["/", "/home"]} reads={folders} active={null} context={context} viewer={null} drawn={useRowsAfterWindow()} />
  const open = async () => {
    const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
    t.after(async () => { await act(async () => root.unmount()); host.remove() })
    await act(async () => root.render(<Window folders={reads} />))
    return { host, root, rows: () => [...host.querySelectorAll<HTMLElement>("[data-files-entry]")].map(row => row.dataset.filesEntry) }
  }
  // The test page has no frames of its own; without them a window draws its rows at once.
  const frames: FrameRequestCallback[] = [], { requestAnimationFrame, cancelAnimationFrame } = globalThis
  Object.assign(globalThis, { requestAnimationFrame: (callback: FrameRequestCallback) => frames.push(callback), cancelAnimationFrame() {} })
  t.after(() => { Object.assign(globalThis, { requestAnimationFrame, cancelAnimationFrame }) })

  const first = await open()
  assert.equal(first.host.querySelectorAll("[data-files-column]").length, 2, "both columns are in the first picture")
  assert.deepEqual(first.rows(), [], "no row is drawn with it")
  await act(async () => { for (const frame of frames.splice(0)) frame(0); await new Promise(done => setTimeout(done, 5)) })
  assert.deepEqual(first.rows(), ["/home", "/tmp", "/home/plan.txt"], "the rows come right after the first picture")
  await act(async () => first.root.render(<Window folders={new Map([...reads, ["/home", read("/home/new.txt")]])} />))
  assert.deepEqual(first.rows(), ["/home", "/tmp", "/home/new.txt"], "a later change is drawn at once")

  assert.deepEqual((await open()).rows(), ["/home", "/tmp", "/home/plan.txt"], "a window opened later has its rows in its first picture")
})

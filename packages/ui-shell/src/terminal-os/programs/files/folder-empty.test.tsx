// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { FilesColumns } from "./files-columns.js"
import { FilesIcons, FilesList } from "./files-list.js"
import { PhoneFiles } from "./phone-files.js"

const nothing = () => {}
const context = { selected: new Set(), cut: new Set(), pick: nothing, open: nothing, menu: nothing, drag: { dragging: new Set(), over: null, hint: null, start: nothing, end: nothing, target: () => ({}) } } as never
const file = { path: "/a/one.txt", name: "one.txt", kind: "file", size: 1, modifiedMs: null }
const views = {
  columns: (read: never) => createElement(FilesColumns, { chain: ["/a"], reads: new Map([["/a", read]]), active: null, context, viewer: null } as never),
  list: (read: never) => createElement(FilesList, { current: read, context }),
  icons: (read: never) => createElement(FilesIcons, { current: read, context }),
  phone: (read: never) => createElement(PhoneFiles, { folder: "/a", active: null, read, context, viewer: null, restore: nothing }),
}

for (const [name, view] of Object.entries(views)) test(`an empty folder says so, one that is read or refused does not (${name})`, () => {
  const says = (read: object) => renderToStaticMarkup(view(read as never)).split("No files yet.").length - 1
  assert.equal(says({ listing: { entries: [] }, refusal: null }), 1)
  assert.equal(says({ listing: { entries: [file] }, refusal: null }), 0)
  assert.equal(says({ listing: null, refusal: null }), 0)
  assert.equal(says({ listing: null, refusal: "This folder cannot be read." }), 0)
})

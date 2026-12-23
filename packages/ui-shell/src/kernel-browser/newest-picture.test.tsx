// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { rememberBrowserPicture } from "./last-picture.js"
import { NewestPicture } from "./newest-picture.js"

// Set after the imports: the capture module takes a whole browser's own functions when a page is there as it loads.
const dom = new JSDOM("<!doctype html><body></body>")
Object.assign(globalThis, { window: dom.window, document: dom.window.document })

const image = "data:image/png;base64,AAAA"

for (const [name, place] of Object.entries({
  "a Room's window": { "data-room-window": "room-1", "data-room-kernel-id": "machine-1" },
  "the Browser's own window": { "data-browser-window": "", "data-browser-kernel": "machine-1", "data-browser-owner": "person" },
})) test(`${name} shows its machine's last picture until the page is there`, async t => {
  rememberBrowserPicture({ tab_id: "tab", generation: 1, document_id: "page", url: "https://example.com/" }, image, "machine-1")
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<section {...place}><NewestPicture><p>Opening the home page…</p></NewestPicture></section>))
  assert.equal(host.querySelector("img")?.getAttribute("src"), image)
  assert.equal(host.querySelector("p"), null)
  await act(async () => root.render(<section {...place} key="other" data-room-kernel-id={undefined} data-browser-kernel="machine-2"><NewestPicture><p>Opening the home page…</p></NewestPicture></section>))
  assert.equal(host.querySelector("img"), null, "another machine's picture is never shown")
  assert.ok(host.querySelector("p"))
})

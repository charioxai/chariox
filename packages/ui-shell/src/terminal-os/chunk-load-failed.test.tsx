// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { terminalOsStyles } from "./styles.js"

test("ChunkLoadFailed renders centered placeholder-view with a normal-width Reload Chariox button", async t => {
  assert.match(
    terminalOsStyles,
    /\.window-body\s*>\s*\.chunk-load-failed[^}]*flex:\s*1 1 auto;/,
    "failed window chunk must fill the window body to center cleanly",
  )
  assert.match(
    terminalOsStyles,
    /\.chunk-load-failed\s+\.button-inverted\s*\{[^}]*width:\s*auto;/,
    "Reload Chariox button must stay normal width instead of stretching full width",
  )

  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => {
    root.render(<ChunkLoadFailed message="Room did not load." />)
  })

  const view = host.querySelector<HTMLElement>(".placeholder-view.chunk-load-failed")
  assert.ok(view, "ChunkLoadFailed wraps its message and button in .placeholder-view.chunk-load-failed")
  assert.equal(view.querySelector("[data-chunk-load-failed]")?.textContent, "Room did not load.")
  assert.equal(view.querySelector('[data-action="reload-after-failed-chunk"]')?.textContent, "Reload Chariox")
})

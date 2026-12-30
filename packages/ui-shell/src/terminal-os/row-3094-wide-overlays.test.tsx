// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { deferredChunk, useDeferredChunk, waitForForegroundChunks } from "./deferred-chunk.js"
import { overviewStyles } from "./overview-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { workflowStyles } from "./workflows/workflow-styles.js"

test("row 3094: overlays paint immediately without fade/blur cascade and background prefetch yields to user-opened chunks", async t => {
  assert.doesNotMatch(prototypeStyles, /overlay-in/, "prototypeStyles must not fade .shell-overlay with overlay-in")
  assert.match(prototypeStyles, /\.shell-overlay \{[^}]*backdrop-filter:\s*none;/, ".shell-overlay must not blur full viewport")
  assert.match(prototypeStyles, /@media \(min-width: 701px\) \{ \.shell-overlay \{ contain: strict; will-change: transform; \} \}/, "desktop .shell-overlay must isolate onto its own compositor layer")
  assert.match(prototypeStyles, /\.app-popup-layer \{[^}]*backdrop-filter:\s*none;/, ".app-popup-layer must not blur full viewport")
  assert.match(overviewStyles, /\.window-list-overlay \{[^}]*backdrop-filter:\s*none;/, "overviewStyles .window-list-overlay must not blur full viewport")
  assert.match(workflowStyles, /\.window-list-overlay \{[^}]*backdrop-filter:\s*none;/, "workflowStyles .window-list-overlay must not blur full viewport")

  let releaseChunk!: (value: { readonly ok: true }) => void
  const chunk = deferredChunk("row-3094-test", () => new Promise<{ readonly ok: true }>(resolve => { releaseChunk = resolve }))
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })

  function Probe() {
    const state = useDeferredChunk(chunk)
    return <span>{state === "loading" || state === "failed" ? state : "ready"}</span>
  }
  await act(async () => { root.render(<Probe />) })

  let resumed = false
  const waiter = waitForForegroundChunks().then(() => { resumed = true })
  await new Promise(resolve => setTimeout(resolve, 15))
  assert.equal(resumed, false, "background prefetch must wait while a user-opened chunk is still loading")

  await act(async () => {
    releaseChunk({ ok: true })
    await waiter
  })
  assert.equal(resumed, true, "background prefetch resumes once the user-opened chunk settles")
})

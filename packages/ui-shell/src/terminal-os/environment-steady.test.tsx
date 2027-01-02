// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keep EnvironmentEmpty status line and action button width steady when toggling between Draft with agent and Stop.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { EnvironmentEmpty } from "./environment-parts.js"
import { environmentStyles } from "./environment-styles.js"

test("EnvironmentEmpty styles keep the status line and Draft/Stop button width steady when toggling", async t => {
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  await act(async () => root.render(
    <EnvironmentEmpty project="workspace" drafting={false} note={null} draft={() => {}} stop={() => {}} />,
  ))
  assert.equal(host.querySelector(".env-empty-line")?.textContent, "No Environment for workspace yet.")
  assert.equal(host.querySelector(".env-empty .button-secondary")?.textContent, "Draft with agent")

  await act(async () => root.render(
    <EnvironmentEmpty project="workspace" drafting={true} note={null} draft={() => {}} stop={() => {}} />,
  ))
  assert.equal(host.querySelector(".env-empty-line")?.textContent, "Drafting with agent")
  assert.equal(host.querySelector(".env-empty .button-secondary")?.textContent, "Stop")

  assert.match(
    environmentStyles,
    /\.terminal-os \.env-empty-line\s*\{\s*width:\s*100%;\s*text-align:\s*center;\s*\}/,
    ".env-empty-line must span full width centered so switching from the project sentence to 'Drafting with agent' never shifts horizontally",
  )
  assert.match(
    environmentStyles,
    /\.terminal-os \.env-empty \.button-secondary\s*\{\s*min-width:\s*18ch;\s*justify-content:\s*center;\s*\}/,
    "Environment empty action button must reserve a steady 18ch width so 'Draft with agent' -> 'Stop' never shrinks or shifts horizontally",
  )
  assert.match(
    environmentStyles,
    /@media \(max-width: 700px\)\s*\{\s*\.terminal-os \.env-empty \.button-secondary\s*\{\s*height:\s*auto;\s*min-height:\s*var\(--touch-target\);\s*\}\s*\}/,
    "Environment empty action button must use the 44px phone touch target height at <= 700px",
  )
})

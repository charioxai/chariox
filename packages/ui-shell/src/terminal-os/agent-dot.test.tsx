// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { readFileSync } from "node:fs"
import { AgentDot } from "./agent-dot.js"
import { prototypeStyles } from "./prototype-styles.js"

test("row 2161: error mark never draws a lone letter E, shows a plain dot in tight places, and shows the whole word Error where there is room", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(<>
    <AgentDot status="error" data-testid="compact" />
    <AgentDot status="error" label data-testid="labeled" />
  </>))

  const compact = host.querySelector('[data-testid="compact"]')!
  const labeled = host.querySelector('[data-testid="labeled"]')!
  assert.equal(compact.textContent, "", "compact error dot has no lone letter E")
  assert.equal(labeled.textContent, "Error", "labeled error mark spells the whole word Error")
  assert.match(labeled.className, /\bagent-dot-labeled\b/)

  const dotError = prototypeStyles.match(/\.terminal-os \.agent-dot\.error \{([^}]*)\}/)?.[1] ?? ""
  assert.match(dotError, /background:\s*var\(--danger\)/, "compact error dot paints a danger circle like unread/waiting dots")
  assert.doesNotMatch(dotError, /border-radius:\s*0/, "compact error dot stays circular")

  const subAgentSource = readFileSync(new URL("../../src/terminal-os/sub-agent-ui.tsx", import.meta.url), "utf8")
  assert.doesNotMatch(subAgentSource, /===\s*"error"\s*\?\s*"E"/, "sub-agent error marks never render a lone letter E")
})

test("row 2979: AgentDot supports custom 'Usage over' label when error status is a usage-limit choice, and hides it when idle", async t => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })

  await act(async () => root.render(<>
    <AgentDot status="error" label="Usage over" data-testid="usage-over" />
    <AgentDot status="idle" label="Usage over" data-testid="idle-armed" />
  </>))

  const usageOver = host.querySelector('[data-testid="usage-over"]')!
  const idleArmed = host.querySelector('[data-testid="idle-armed"]')!
  assert.equal(usageOver.textContent, "Usage over")
  assert.match(usageOver.className, /\bagent-dot-labeled\b/)
  assert.equal(idleArmed.textContent, "")
  assert.doesNotMatch(idleArmed.className, /\bagent-dot-labeled\b/)
})

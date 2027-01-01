// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import { PublicationCard } from "./publication-controls.js"
import type { WorkflowSession } from "../data/workflow-session.js"

test("row 3009: PublicationCard shows one plain sentence when Start fails and clears it when running", async () => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const controller = {
    publicationRuntime: async () => {
      throw new Error("chariox-cli was not found beside `/usr/local/bin/chariox-kernel`; set CHARIOX_CLI_BIN")
    },
    request: async () => ({}),
  } as unknown as WorkflowSession
  const publication = {
    id: "pub-1",
    alias: "intake",
    route: "/intake",
    kind: "ingress",
    enabled: true,
    status: "stopped",
  } as never

  await act(async () => {
    root.render(<PublicationCard publication={publication} roomId="room-1" controller={controller} run={fn => { void fn() }} />)
  })

  const startButton = host.querySelector<HTMLButtonElement>("button")
  assert.equal(startButton?.textContent, "Start")
  await act(async () => {
    startButton?.click()
    await new Promise(resolve => setTimeout(resolve, 0))
  })

  const alert = host.querySelector<HTMLElement>("[data-publication-error]")
  assert.ok(alert, "expected plain error sentence on failed start")
  assert.equal(alert.getAttribute("role"), "alert")
  assert.equal(alert.textContent, "This machine's Chariox is incomplete. Update it.")
  assert.doesNotMatch(alert.textContent ?? "", /chariox-cli|CHARIOX_CLI_BIN|\/usr\//)
  assert.doesNotMatch(host.textContent ?? "", /No address yet\. Start the trigger to get one\./, "failed start shows only the reason, not the empty-address prompt")

  await act(async () => {
    root.render(<PublicationCard publication={{ ...(publication as object), status: "running", open_url: "http://127.0.0.1:4100/" } as never} roomId="room-1" controller={controller} run={fn => { void fn() }} />)
  })
  assert.ok(host.querySelector("[data-publication-error]") === null, "error clears once running")

  await act(async () => { root.unmount() })
  host.remove()
})

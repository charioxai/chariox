// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { RoomInteraction } from "@chariox/terminal-domain"
import { InteractionCards } from "./interaction-cards.js"
import { captureUiErrors } from "./test-ui-errors.js"

function fakeFile(name: string, size: number, type = "text/plain"): File {
  const file = new window.File(["hello"], "x", { type })
  Object.defineProperty(file, "name", { value: name })
  Object.defineProperty(file, "size", { value: size })
  return file
}

test("row 2245: InteractionCards sanitizes File.name before grantFiles and before formatting oversize errors", async t => {
  const prevReader = globalThis.FileReader
  globalThis.FileReader = window.FileReader
  t.after(() => { globalThis.FileReader = prevReader })
  const logged = captureUiErrors(t)

  const interaction: RoomInteraction = {
    id: "req-1",
    agentId: "agent-1",
    shownInAgentId: "agent-1",
    askerName: "Notes",
    kind: "choice",
    cardType: "Question",
    level: "info",
    title: "Share a file",
    message: "Pick a file for Notes",
    requestedAtMs: Date.now(),
    choices: [{ id: "choose_files", label: "Choose files", style: "primary", unlock: null, requiresPasskey: false }, { id: "decline", label: "Decline", style: null, unlock: null, requiresPasskey: false }],
    customChoice: null,
    filePick: { operationId: "op-1" },
  }

  const granted: { name: string; contentsBase64: string }[][] = []
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => {
    root.render(
      <InteractionCards
        roomId="room-1"
        interactions={[interaction]}
        actions={{
          answer: async () => {},
          sudo: async () => {},
          passkey: () => false,
          grantFiles: async (_it, files) => { granted.push([...files]) },
        }}
        agentName="Notes"
      />,
    )
  })

  const input = host.querySelector<HTMLInputElement>("input[data-choose-files-input]")!
  assert.ok(input, "file input rendered for filePick card")

  // 1. Oversize file with host folder path must NOT leak path in error banner.
  Object.defineProperty(input, "files", { configurable: true, value: [fakeFile("/Users/owner/secret/huge.md", 600 * 1024)] })
  await act(async () => {
    input.dispatchEvent(new window.Event("change", { bubbles: true }))
    await new Promise(r => setTimeout(r, 20))
  })
  const alertText = host.querySelector("[role='alert']")?.textContent ?? ""
  assert.match(alertText, /huge\.md is larger than 512 KB/)
  assert.ok(!alertText.includes("Users") && !alertText.includes("secret"), `error banner leaked path: ${alertText}`)

  // 2. Invalid file name is rejected before calling actions.grantFiles.
  Object.defineProperty(input, "files", { configurable: true, value: [fakeFile("../..", 5)] })
  await act(async () => {
    input.dispatchEvent(new window.Event("change", { bubbles: true }))
    await new Promise(r => setTimeout(r, 20))
  })
  assert.match(host.querySelector("[role='alert']")?.textContent ?? "", /invalid name/)
  assert.equal(granted.length, 0)

  // 3. Valid file with host folder path passes sanitized basename to actions.grantFiles.
  Object.defineProperty(input, "files", { configurable: true, value: [fakeFile("/Users/owner/secret/notes\u0085.md", 5)] })
  await act(async () => {
    input.dispatchEvent(new window.Event("change", { bubbles: true }))
    await new Promise(r => setTimeout(r, 20))
  })
  assert.equal(granted.length, 1)
  assert.equal(granted[0]![0]!.name, "notes.md")
  assert.ok(logged.scopes().includes("interaction.grantFiles"))
})

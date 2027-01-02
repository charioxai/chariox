// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { WorkflowProofCheck } from "@chariox/kernel-transport/runtime-types"
import { ProofChecksEditor } from "./proof-checks-editor.js"

function setInputValue(input: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) {
  const proto = Object.getPrototypeOf(input) as { value?: string } | null
  const setter = proto ? Object.getOwnPropertyDescriptor(proto, "value")?.set : undefined
  if (setter) setter.call(input, value)
  else input.value = value
  const EventCtor = input.ownerDocument.defaultView?.Event ?? Event
  input.dispatchEvent(new EventCtor("input", { bubbles: true }))
  input.dispatchEvent(new EventCtor("change", { bubbles: true }))
}

test("ProofChecksEditor adds, configures, validates, and saves plain-language proof checks", async () => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const saved: (readonly WorkflowProofCheck[])[] = []

  try {
    await act(async () => {
      root.render(
        <ProofChecksEditor
          nodeId="node-1"
          checks={[]}
          busy={false}
          onSave={checks => saved.push(checks)}
        />,
      )
    })

    assert.match(host.textContent ?? "", /No proof checks yet/)

    // Add a file_exists check with referenced .png extensions.
    const addButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Add check"))
    assert.ok(addButton, "Add check button should exist")
    await act(async () => { addButton.click() })

    // Saving with an empty path shows a plain validation error.
    const saveButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Save proof checks"))
    assert.ok(saveButton, "Save proof checks button should exist")
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 0)
    assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /needs a file path/i)

    // Fill label, file path, and referenced extensions.
    const card = host.querySelector('[data-proof-check-index="0"]')
    assert.ok(card)
    const inputs = Array.from(card.querySelectorAll("input"))
    await act(async () => {
      setInputValue(inputs[0]!, "QA report and pictures")
      setInputValue(inputs[1]!, "qa-runs/report.md")
      setInputValue(inputs[2]!, ".png, .jpg")
    })

    // Add a second check: fields_differ.
    await act(async () => { addButton.click() })
    const card2 = host.querySelector('[data-proof-check-index="1"]')
    assert.ok(card2)
    const kindSelect = card2.querySelector("select") as HTMLSelectElement
    await act(async () => {
      setInputValue(kindSelect, "fields_differ")
    })
    const card2Inputs = Array.from(card2.querySelectorAll("input"))
    await act(async () => {
      setInputValue(card2Inputs[0]!, "Reviewer differs from author")
      setInputValue(card2Inputs[1]!, "review.json")
    })

    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 1)
    assert.deepEqual(saved[0], [
      {
        kind: "file_exists",
        label: "QA report and pictures",
        path: "qa-runs/report.md",
        require_fresh: true,
        referenced_extensions: [".png", ".jpg"],
      },
      {
        kind: "fields_differ",
        label: "Reviewer differs from author",
        path: "review.json",
        first: { kind: "json_pointer", pointer: "/author" },
        second: { kind: "json_pointer", pointer: "/reviewer" },
        require_fresh: true,
      },
    ])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

test("ProofChecksEditor preserves comma and trailing space while typing extensions character-by-character", async () => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const saved: (readonly WorkflowProofCheck[])[] = []

  try {
    await act(async () => {
      root.render(
        <ProofChecksEditor
          nodeId="node-2"
          checks={[]}
          busy={false}
          onSave={checks => saved.push(checks)}
        />,
      )
    })

    const addButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Add check"))
    assert.ok(addButton)
    await act(async () => { addButton.click() })

    const card = host.querySelector('[data-proof-check-index="0"]')
    assert.ok(card)
    const inputs = Array.from(card.querySelectorAll("input"))
    const pathInput = inputs[1]!
    const extInput = inputs[2]!
    await act(async () => { setInputValue(pathInput, "qa-runs/report.md") })

    // Type ".png, .jpg" step-by-step and confirm the controlled input never eats the comma or space.
    for (const partial of [".p", ".pn", ".png", ".png,", ".png, ", ".png, .", ".png, .j", ".png, .jp", ".png, .jpg"]) {
      await act(async () => { setInputValue(extInput, partial) })
      assert.equal(extInput.value, partial, `controlled extensions input must preserve "${partial}" while typing`)
    }

    const saveButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Save proof checks"))
    assert.ok(saveButton)
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 1)
    assert.deepEqual(saved[0], [
      {
        kind: "file_exists",
        path: "qa-runs/report.md",
        require_fresh: true,
        referenced_extensions: [".png", ".jpg"],
      },
    ])
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

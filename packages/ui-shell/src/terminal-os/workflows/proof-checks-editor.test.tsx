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

test("ProofChecksEditor configures, validates, and saves a command proof check", async () => {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  const saved: (readonly WorkflowProofCheck[])[] = []

  try {
    await act(async () => {
      root.render(
        <ProofChecksEditor
          nodeId="node-cmd"
          checks={[]}
          busy={false}
          onSave={checks => saved.push(checks)}
        />,
      )
    })

    const addButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Add check"))
    const saveButton = Array.from(host.querySelectorAll("button")).find(b => b.textContent?.includes("Save proof checks"))
    assert.ok(addButton && saveButton)
    await act(async () => { addButton.click() })

    const card = host.querySelector('[data-proof-check-index="0"]')
    assert.ok(card)
    const kindSelect = card.querySelector("select") as HTMLSelectElement
    await act(async () => { setInputValue(kindSelect, "command") })

    // Saving without a program name fails validation cleanly.
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 0)
    assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /needs a program name/i)

    // Fill label, program, individual arguments, subfolder, and time limit.
    const addArgButton = Array.from(card.querySelectorAll("button")).find(b => b.textContent?.includes("Add argument"))
    assert.ok(addArgButton, "Add argument button should exist")
    await act(async () => { addArgButton.click() })
    await act(async () => { addArgButton.click() })
    await act(async () => { addArgButton.click() })
    const inputs = Array.from(card.querySelectorAll("input"))
    const argBoxes = Array.from(card.querySelectorAll("textarea"))
    assert.equal(argBoxes.length, 3)
    await act(async () => {
      setInputValue(inputs[0]!, "Smoke suite passes")
      setInputValue(inputs[1]!, "python3")
      setInputValue(argBoxes[0]!, "-m")
      setInputValue(argBoxes[1]!, "pytest")
      setInputValue(argBoxes[2]!, "-q")
      setInputValue(inputs[2]!, "tests")
      setInputValue(inputs[3]!, "45")
    })

    // Invalid timeout (> 300s) is rejected.
    await act(async () => { setInputValue(inputs[3]!, "600") })
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 0)
    assert.match(host.querySelector('[role="alert"]')?.textContent ?? "", /between 0.1 and 300 seconds/i)

    await act(async () => { setInputValue(inputs[3]!, "45") })
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 1)
    assert.deepEqual(saved[0], [
      {
        kind: "command",
        label: "Smoke suite passes",
        argv: ["python3", "-m", "pytest", "-q"],
        cwd: "tests",
        timeout_ms: 45_000,
      },
    ])

    // Round-trip multiline script and empty argument untouched when editing another check or label.
    await act(async () => {
      root.render(
        <ProofChecksEditor
          nodeId="node-cmd-lossless"
          checks={[
            {
              kind: "command",
              label: "Failing python script",
              argv: ["python3", "-c", "import sys\nsys.exit(1)", ""],
              timeout_ms: 500,
            },
            {
              kind: "file_exists",
              label: "Report",
              path: "report.md",
              require_fresh: true,
            },
          ]}
          busy={false}
          onSave={checks => saved.push(checks)}
        />,
      )
    })
    const cmdCard = host.querySelector('[data-proof-check-index="0"]')
    const fileCard = host.querySelector('[data-proof-check-index="1"]')
    assert.ok(cmdCard && fileCard)
    const cmdInputs = Array.from(cmdCard.querySelectorAll("input"))
    assert.equal(cmdInputs[3]?.value, "0.5")
    const cmdArgBoxes = Array.from(cmdCard.querySelectorAll("textarea"))
    assert.equal(cmdArgBoxes.length, 3)
    assert.equal(cmdArgBoxes[0]?.value, "-c")
    assert.equal(cmdArgBoxes[1]?.value, "import sys\nsys.exit(1)")
    assert.equal(cmdArgBoxes[2]?.value, "")

    // Edit only the sibling check's label and save the full list.
    const fileLabelInput = fileCard.querySelector("input") as HTMLInputElement
    await act(async () => { setInputValue(fileLabelInput, "Updated report") })
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 2)
    assert.deepEqual(saved[1], [
      {
        kind: "command",
        label: "Failing python script",
        argv: ["python3", "-c", "import sys\nsys.exit(1)", ""],
        timeout_ms: 500,
      },
      {
        kind: "file_exists",
        label: "Updated report",
        path: "report.md",
        require_fresh: true,
      },
    ])

    // Removing the empty argument removes only that entry while keeping the multiline script intact.
    const removeEmptyArg = cmdCard.querySelector('button[aria-label="Remove argument 3"]') as HTMLButtonElement
    assert.ok(removeEmptyArg)
    await act(async () => { removeEmptyArg.click() })
    await act(async () => { saveButton.click() })
    assert.equal(saved.length, 3)
    assert.deepEqual(saved[2]![0], {
      kind: "command",
      label: "Failing python script",
      argv: ["python3", "-c", "import sys\nsys.exit(1)"],
      timeout_ms: 500,
    })

    // Editor states the Build + no-asking requirement in plain caption text without adding a warning barrier.
    assert.match(cmdCard.textContent ?? "", /Build mode and works without asking/i)
    assert.equal(
      host.querySelector("[data-proof-command-rights-warning]"),
      null,
      "editor must not render a standing warning barrier",
    )
  } finally {
    await act(async () => { root.unmount() })
    host.remove()
  }
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { JSDOM } from "jsdom"

import { controlElement, runShellUiAction, shellUiControl, type ShellUiContext } from "./shell-ui-actions.js"
import { createShellUiHost, PROMPT_HIDE_MIN_PROTOCOL } from "./shell-ui-host.js"
import { shellUiState } from "./shell-ui-state.js"
import type { UiPresence } from "./ui-presence.js"

const emptyPresence: UiPresence = { pointer: null, ring: null, using: [] }

function makeContext(overrides: Partial<ShellUiContext> = {}): ShellUiContext {
  const state = initialShellState()
  return {
    state,
    change: () => {},
    outline: [],
    currentKernel: null,
    openers: {} as ShellUiContext["openers"],
    installedApps: [],
    openInstalledApp: () => {},
    closeWindow: () => {},
    forceCloseWindow: () => {},
    popOutWindow: () => ({ opened: true }),
    focusWindow: () => {},
    dock: { kept: [], hidden: false, revealed: false, keep: () => {}, remove: () => {}, toggleHidden: () => {}, show: () => {} },
    panel: { open: false, pinned: false, width: "compact", setOpen: () => {}, setPinned: () => {}, setWidth: () => {}, choose: () => {} },
    roomPane: () => {},
    ...overrides,
  } as unknown as ShellUiContext
}

test("row 2924: shell-ui-host gates prompt.hide declaration on protocol >= 1130", async () => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>")
  const host = createShellUiHost({
    context: () => makeContext(),
    root: () => dom.window.document,
    presence: createStore(emptyPresence),
  })
  const namesOf = async (protocol?: number | null) =>
    ((await host.declarations(protocol)) as ReadonlyArray<{ readonly name: string }>).map(entry => entry.name)

  assert.equal((await namesOf(undefined)).includes("prompt.hide"), false, "undefined protocol omits prompt.hide")
  assert.equal((await namesOf(null)).includes("prompt.hide"), false, "null protocol omits prompt.hide")
  assert.equal((await namesOf(PROMPT_HIDE_MIN_PROTOCOL - 1)).includes("prompt.hide"), false, "older protocol 1129 omits prompt.hide")
  assert.equal((await namesOf(1117)).includes("prompt.hide"), false, "v0.1.3 protocol 1117 omits prompt.hide")
  assert.equal((await namesOf(PROMPT_HIDE_MIN_PROTOCOL)).includes("prompt.hide"), true, "protocol 1130 includes prompt.hide")
  assert.equal((await namesOf(PROMPT_HIDE_MIN_PROTOCOL + 1)).includes("prompt.hide"), true, "newer protocol includes prompt.hide")
})

test("row 2924: prompt.hide toggles desktop prompt area and refuses cleanly on phone", async () => {
  let hidden = false
  const calls: boolean[] = []
  const desktopCtx = makeContext({
    prompt: {
      get hidden() { return hidden },
      compact: false,
      setHidden(next) { hidden = next; calls.push(next) },
    },
  })
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: true }), { hidden: true })
  assert.equal(hidden, true)
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: true }), { hidden: true })
  assert.deepEqual(calls, [true], "idempotent hide does not re-fire setter")
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: false }), { hidden: false })
  assert.equal(hidden, false)
  assert.deepEqual(calls, [true, false])

  const phoneCtx = makeContext({
    prompt: { hidden: false, compact: true, setHidden() { throw new Error("phone must not mutate desktop prompt") } },
  })
  await assert.rejects(
    async () => runShellUiAction(phoneCtx, "prompt.hide", { hidden: true }),
    (error: { code?: string; message?: string }) => error.code === "unavailable_on_phone",
  )
})

test("row 2924: shellUiState exposes promptHidden and prompt:hide/show controls on desktop only", () => {
  const state = initialShellState()
  const base = {
    state,
    outline: [],
    identity: { name: "Linux · Chrome", kind: "desktop" as const },
    focusedAtMs: 1000,
    dock: { kept: [], hidden: false },
    panel: { open: false, pinned: false, width: "compact", shows: null },
    viewport: { width: 1440, height: 900, dpr: 1 },
    theme: "light",
  }

  const shownSnap = shellUiState({ ...base, compact: false, promptHidden: false })
  assert.equal(shownSnap.promptHidden, false)
  assert.ok((shownSnap.controls as string[]).includes("prompt:hide"))
  assert.equal((shownSnap.controls as string[]).includes("prompt:show"), false)

  const hiddenSnap = shellUiState({ ...base, compact: false, promptHidden: true })
  assert.equal(hiddenSnap.promptHidden, true)
  assert.ok((hiddenSnap.controls as string[]).includes("prompt:show"))
  assert.equal((hiddenSnap.controls as string[]).includes("prompt:hide"), false)

  const phoneSnap = shellUiState({ ...base, compact: true, viewport: { width: 390, height: 844, dpr: 2 }, promptHidden: false })
  assert.equal((phoneSnap.controls as string[]).includes("prompt:hide"), false)
  assert.equal((phoneSnap.controls as string[]).includes("prompt:show"), false)

  assert.equal(shellUiControl("prompt.hide", { hidden: true }), "prompt:hide")
  assert.equal(shellUiControl("prompt.hide", { hidden: false }), "prompt:show")

  const dom = new JSDOM('<!doctype html><html><body><button data-action="hide-prompt-bar"></button><button data-action="show-prompt-bar"></button></body></html>')
  assert.equal(controlElement(dom.window.document, "prompt:hide")?.getAttribute("data-action"), "hide-prompt-bar")
  assert.equal(controlElement(dom.window.document, "prompt:show")?.getAttribute("data-action"), "show-prompt-bar")
})

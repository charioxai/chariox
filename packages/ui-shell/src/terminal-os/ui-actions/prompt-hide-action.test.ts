// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { createStore } from "@chariox/terminal-domain"
import { initialShellState } from "@chariox/terminal-os-model"
import { JSDOM } from "jsdom"

import { controlElement, runShellUiAction, shellUiControl, type ShellUiContext } from "./shell-ui-actions.js"
import { createShellUiHost } from "./shell-ui-host.js"
import { shellUiState } from "./shell-ui-state.js"
import { resetFloatingPromptRuntimeForTests, waitForFloatingPromptReady } from "../floating-prompt-pref.js"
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

test("row 2924: shell-ui-host unconditionally declares prompt.hide without protocol version gating", async () => {
  const dom = new JSDOM("<!doctype html><html><body></body></html>")
  const host = createShellUiHost({
    context: () => makeContext(),
    root: () => dom.window.document,
    presence: createStore(emptyPresence),
  })
  const names = ((await host.declarations()) as ReadonlyArray<{ readonly name: string }>).map(entry => entry.name)
  assert.equal(names.includes("prompt.hide"), true, "shell-ui-host declares prompt.hide unconditionally")
})

test("row 2924: prompt.hide toggles desktop prompt area, reports real on-screen state when chunk failed, and refuses cleanly on phone", async () => {
  let hidden = false
  const calls: boolean[] = []
  const desktopCtx = makeContext({
    prompt: {
      get hidden() { return hidden },
      compact: false,
      setHidden(next) { hidden = next; calls.push(next); return hidden },
    },
  })
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: true }), { hidden: true })
  assert.equal(hidden, true)
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: true }), { hidden: true })
  assert.deepEqual(calls, [true], "idempotent hide does not re-fire setter")
  assert.deepEqual(await runShellUiAction(desktopCtx, "prompt.hide", { hidden: false }), { hidden: false })
  assert.equal(hidden, false)
  assert.deepEqual(calls, [true, false])

  // Failed floating-prompt chunk leaves the docked prompt visible: prompt.hide must refuse clearly with a reason (both sync and async failure).
  const failedChunkCtx = makeContext({
    prompt: {
      hidden: false,
      compact: false,
      setHidden() { return false },
    },
  })
  await assert.rejects(
    async () => runShellUiAction(failedChunkCtx, "prompt.hide", { hidden: true }),
    (error: { code?: string; message?: string }) =>
      error.code === "floating_prompt_unavailable"
      && error.message === "The prompt bar could not be hidden: this part of the page did not load. It is still on the screen.",
  )

  const asyncFailedChunkCtx = makeContext({
    prompt: {
      hidden: false,
      compact: false,
      async setHidden() { await Promise.resolve(); return false },
    },
  })
  await assert.rejects(
    async () => runShellUiAction(asyncFailedChunkCtx, "prompt.hide", { hidden: true }),
    (error: { code?: string; message?: string }) =>
      error.code === "floating_prompt_unavailable"
      && error.message === "The prompt bar could not be hidden: this part of the page did not load. It is still on the screen.",
  )

  // Caution 3: a hanging fetch that neither resolves nor rejects settles cleanly to false after the timeout (never hangs the agent).
  try {
    resetFloatingPromptRuntimeForTests(() => new Promise(() => {}))
    const start = Date.now()
    const ready = await waitForFloatingPromptReady(40)
    assert.equal(ready, false, "hanging floating-prompt fetch must time out cleanly to false")
    assert.ok(Date.now() - start < 2000, "timeout must bound agent wait")
  } finally {
    resetFloatingPromptRuntimeForTests()
  }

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

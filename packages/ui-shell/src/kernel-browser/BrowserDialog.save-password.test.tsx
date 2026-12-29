// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../terminal-os/test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelBrowserDialog } from "@chariox/kernel-client/kernel-browser"
import { BrowserDialog } from "./BrowserDialog.js"
import { KernelBrowserController } from "./controller.js"
import { KernelBrowserModal } from "./modal.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { Overlay } from "../terminal-os/overlay.js"
import { screenshotStyles } from "../styles/screenshot.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function makeShellViewport(): { shellRoot: HTMLDivElement; viewport: HTMLDivElement; pageControl: HTMLButtonElement; host: HTMLDivElement } {
  const shellRoot = document.createElement("div")
  shellRoot.className = "terminal-os"
  const shell = document.createElement("div")
  shell.className = "shell"
  const viewport = document.createElement("div")
  viewport.className = "kernel-browser-page"
  const pageControl = document.createElement("button")
  pageControl.type = "button"
  pageControl.textContent = "Page control"
  const host = document.createElement("div")
  viewport.append(pageControl, host)
  shell.append(viewport)
  shellRoot.append(shell)
  document.body.append(shellRoot)
  return { shellRoot, viewport, pageControl, host }
}

test("save_password BrowserDialog waits beside the page without stealing focus or swallowing clicks", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()
  assert.equal(document.activeElement, pageControl)

  const answers: Array<{ action: "accept" | "dismiss"; promptText?: string }> = []
  const controller = {
    answerDialog: async (_dialog: KernelBrowserDialog, action: "accept" | "dismiss", promptText?: string) => {
      answers.push({ action, promptText })
    },
  } as unknown as KernelBrowserController

  const dialog: KernelBrowserDialog = {
    dialog_id: "dlg-save-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    kind: "save_password",
    message: "Save password for a.test?",
    origin: "http://a.test",
    default_prompt: "a.test",
  }

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(<BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />)
  })

  // Opening the offer must not pull focus away from the page.
  assert.equal(document.activeElement, pageControl)

  const layer = viewport.querySelector<HTMLElement>(".kernel-browser-offer-layer")
  assert.ok(layer, "save_password dialog renders with kernel-browser-offer-layer")

  const saveButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='accept']")
  const dismissButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='dismiss']")
  assert.ok(saveButton)
  assert.ok(dismissButton)
  assert.equal(saveButton.hasAttribute("data-autofocus"), false)

  // A pointerdown on the outer offer layer does not dismiss the offer.
  await act(async () => {
    layer.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, [])

  // Explicit clicks on the offer actions still answer the kernel dialog.
  await act(async () => {
    saveButton.click()
  })
  assert.deepEqual(answers, [{ action: "accept", promptText: undefined }])

  // Focusing inside the offer lets Escape dismiss it.
  dismissButton.focus()
  await act(async () => {
    dismissButton.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, [
    { action: "accept", promptText: undefined },
    { action: "dismiss", promptText: undefined },
  ])

  // CSS rules keep the offer compact in the bottom-right corner and transparent to pointer events while keeping the card interactive.
  assert.match(screenshotStyles, /\.terminal-os \.shell-overlay\.kernel-browser-offer-layer\s*\{[^}]*place-items:\s*end end[^}]*pointer-events:\s*none/)
  assert.match(screenshotStyles, /\[data-browser-dialog-theme="beside"\]\s*\{[^}]*pointer-events:\s*none/)
  assert.match(screenshotStyles, /\.terminal-os \.kernel-browser-offer-layer\s*>\s*\.kernel-browser-dialog\s*\{[^}]*pointer-events:\s*auto/)
})

test("outside the shell only the host of an offer is marked to let the page take the clicks", async (t) => {
  const viewport = document.createElement("div"), host = document.createElement("div")
  document.body.append(viewport, host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    viewport.remove()
    host.remove()
  })
  const controller = { answerDialog: async () => {} } as unknown as KernelBrowserController
  const show = (kind: "save_password" | "confirm") => act(async () => {
    const dialog: KernelBrowserDialog = { dialog_id: `dlg-${kind}`, tab_id: "tab-1", generation: 1, document_id: "doc-1", kind, message: "Question", origin: "http://a.test" }
    root.render(<BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />)
  })
  const mark = () => viewport.querySelector("[data-browser-dialog-theme]")?.getAttribute("data-browser-dialog-theme")

  await show("save_password")
  assert.equal(mark(), "beside")
  await show("confirm")
  assert.equal(mark(), "")
})

test("modal BrowserDialog (confirm) still takes focus and dismisses on backdrop press", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()
  assert.equal(document.activeElement, pageControl)

  const answers: Array<"accept" | "dismiss"> = []
  const controller = {
    answerDialog: async (_dialog: KernelBrowserDialog, action: "accept" | "dismiss") => {
      answers.push(action)
    },
  } as unknown as KernelBrowserController

  const dialog: KernelBrowserDialog = {
    dialog_id: "dlg-confirm-1",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    kind: "confirm",
    message: "Continue?",
    origin: "http://a.test",
  }

  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(<BrowserDialog dialog={dialog} controller={controller} viewport={viewport} />)
  })

  assert.equal(viewport.querySelector(".kernel-browser-offer-layer"), null)
  const acceptButton = viewport.querySelector<HTMLButtonElement>("[data-dialog-action='accept']")
  assert.ok(acceptButton)
  assert.equal(acceptButton.hasAttribute("data-autofocus"), true)
  assert.equal(document.activeElement, acceptButton)

  const layer = viewport.querySelector<HTMLElement>(".kernel-browser-dialog-layer")
  assert.ok(layer)
  await act(async () => {
    layer.dispatchEvent(new window.MouseEvent("pointerdown", { bubbles: true, cancelable: true }))
  })
  assert.deepEqual(answers, ["dismiss"])
})

test("Overlay with beside and deferFocus does not steal focus after animation frame", async (t) => {
  const { shellRoot, viewport, pageControl, host } = makeShellViewport()
  pageControl.focus()

  const queued: Array<() => void> = []
  const originalRaf = window.requestAnimationFrame
  window.requestAnimationFrame = ((cb: FrameRequestCallback) => {
    queued.push(() => cb(0))
    return queued.length
  }) as typeof window.requestAnimationFrame

  const root = createRoot(host)
  t.after(async () => {
    window.requestAnimationFrame = originalRaf
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(
      <Overlay host={viewport} scoped beside deferFocus label="Beside overlay" className="app-popup" onClose={() => {}}>
        <button type="button" data-autofocus="">Inside</button>
      </Overlay>,
    )
  })

  for (const run of queued) run()
  assert.equal(document.activeElement, pageControl)
})

test("row 3005: answerDialog retires save_password at once on saved_to_vault even when a parked state poll is in flight", async () => {
  const dialog: KernelBrowserDialog = {
    dialog_id: "dlg-save-3005",
    tab_id: "tab-1",
    generation: 1,
    document_id: "doc-1",
    kind: "save_password",
    message: "Save password for accounts.example.test to Vault?",
    origin: "https://accounts.example.test",
    default_prompt: "accounts.example.test",
  }
  const releaseWait = { fn: null as (() => void) | null }
  const sent: Array<Record<string, unknown>> = []
  const client = {
    localDaemonProtocolVersion: 1117,
    send: async (req: { KernelBrowser?: { command?: { op?: string } } }, options?: { signal?: AbortSignal }) => {
      const op = req.KernelBrowser?.command?.op
      sent.push(req.KernelBrowser?.command ?? {})
      if (op === "dialog") {
        return {
          KernelBrowser: {
            result: {
              saved_to_vault: {
                credential_id: "browser-login-accounts-example-test-0123456789",
                label: "accounts.example.test",
                origin: "https://accounts.example.test",
              },
            },
          },
        }
      }
      if (op === "state_wait") {
        await new Promise<void>((resolve) => {
          releaseWait.fn = resolve
          options?.signal?.addEventListener("abort", () => resolve(), { once: true })
        })
        return { KernelBrowser: { result: { generation: 1, tabs: [], dialogs: [] } } }
      }
      return { KernelBrowser: { result: { generation: 1, tabs: [], dialogs: [] } } }
    },
  } as unknown as UserAppKernelClient

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "local",
    withoutBand: true,
  })
  controller.dialogs = [dialog]

  // Simulate an active parked state_wait so refreshWindowAccess(true) returns before updating dialogs.
  const poll = controller.refreshWindowAccess(false, 10_000)
  await controller.answerDialog(dialog, "accept")

  assert.equal(
    controller.dialogs.some(current => current.dialog_id === dialog.dialog_id),
    false,
    "saved_to_vault reply must retire the save_password offer immediately so a second click cannot happen",
  )

  // Even if host dismissal failed and a follow-up state reply still lists the saved dialog_id,
  // the retired save_password offer must stay hidden and never reappear.
  let includeSavedDialog = true
  const originalSend = client.send
  client.send = (async (req: { KernelBrowser?: { command?: { op?: string } } }, options?: { signal?: AbortSignal }) => {
    const op = req.KernelBrowser?.command?.op
    if (op === "state_wait") {
      return { KernelBrowser: { result: { generation: 1, tabs: [], dialogs: includeSavedDialog ? [dialog] : [] } } }
    }
    return originalSend(req, options)
  }) as typeof client.send

  releaseWait.fn?.()
  await poll
  await controller.refreshWindowAccess(true)
  assert.equal(
    controller.dialogs.some(current => current.dialog_id === dialog.dialog_id),
    false,
    "retired save_password offer must stay hidden when a follow-up state reply still lists it",
  )

  includeSavedDialog = false
  await controller.refreshWindowAccess(true)
  assert.equal(controller.dialogs.length, 0)
  assert.equal(sent.filter(c => c.op === "dialog").length, 1)
})

test("row 3005: save_password error notice survives document_id change after post-login navigation", async (t) => {
  const { shellRoot, host } = makeShellViewport()
  const originalScrollIntoView = window.Element.prototype.scrollIntoView
  window.Element.prototype.scrollIntoView = () => {}
  let currentDoc = "doc-login"
  let vaultLocked = true
  const dialogCommands: Array<Record<string, unknown>> = []
  const lockError = "The Vault is locked. Unlock the Vault, then click Save to Vault again."
  const makeSaveDialog = (): KernelBrowserDialog => ({
    dialog_id: "dlg-save-nav",
    tab_id: "tab-1",
    generation: 1,
    document_id: currentDoc,
    kind: "save_password",
    message: "Save password for accounts.example.test to Vault?",
    origin: "https://accounts.example.test",
    default_prompt: "accounts.example.test",
  })

  const client = {
    localDaemonProtocolVersion: 1117,
    send: async (req: { KernelBrowser?: { command?: Record<string, unknown> } }) => {
      const cmd = req.KernelBrowser?.command ?? {}
      if (cmd.op === "dialog") {
        dialogCommands.push(cmd)
        if (vaultLocked) throw new Error(lockError)
        return {
          KernelBrowser: {
            result: {
              saved_to_vault: {
                credential_id: "browser-login-accounts-example-test-0123456789",
                label: "accounts.example.test",
                origin: "https://accounts.example.test",
              },
            },
          },
        }
      }
      return {
        KernelBrowser: {
          result: {
            generation: 1,
            tabs: [],
            dialogs: [makeSaveDialog()],
          },
        },
      }
    },
  } as unknown as UserAppKernelClient

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "local",
    withoutBand: true,
  })
  controller.dialogs = [makeSaveDialog()]

  const root = createRoot(host)
  t.after(async () => {
    window.Element.prototype.scrollIntoView = originalScrollIntoView
    await act(async () => root.unmount())
    shellRoot.remove()
  })

  await act(async () => {
    root.render(<KernelBrowserModal controller={controller} open embedded />)
  })

  const saveButton = document.querySelector<HTMLButtonElement>(".kernel-browser-dialog [data-dialog-action='accept']")
  assert.ok(saveButton, "save_password dialog must be mounted by KernelBrowserModal")

  await act(async () => {
    saveButton.click()
  })

  const alertBefore = document.querySelector<HTMLElement>(".kernel-browser-dialog [role='alert']")
  assert.equal(alertBefore?.textContent, lockError)

  // Post-login navigation commits (/login -> /signed-in) and updates save_password.document_id
  // while keeping tab_id, generation, and dialog_id unchanged.
  currentDoc = "doc-signed-in"
  await act(async () => {
    await controller.refreshWindowAccess(true)
  })

  const alertAfter = document.querySelector<HTMLElement>(".kernel-browser-dialog [role='alert']")
  assert.equal(
    alertAfter?.textContent,
    lockError,
    "updating document_id on the same save_password offer must not remount BrowserDialog and wipe the Vault error notice",
  )

  // Unlocking the Vault and retrying sends the latest document_id and retires the offer cleanly.
  vaultLocked = false
  const retryButton = document.querySelector<HTMLButtonElement>(".kernel-browser-dialog [data-dialog-action='accept']")
  assert.ok(retryButton)
  await act(async () => {
    retryButton.click()
  })
  assert.equal(dialogCommands.length, 2)
  assert.equal(dialogCommands[1]?.document_id, "doc-signed-in")
  assert.equal(document.querySelector(".kernel-browser-dialog"), null)
})

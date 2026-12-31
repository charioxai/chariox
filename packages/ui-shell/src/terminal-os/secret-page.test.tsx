// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { startNavigator, type KernelRequest } from "@chariox/terminal-domain"
import { defaultLook } from "@chariox/terminal-os-model"
import { startSecretPage } from "./secret-page.js"
import { FakeKernel, id } from "./shell-test-support.js"

const CANARY = "invented-canary-3258-secret"
const INTERACTION = "secret-request-3258"
const EXPIRED = "This link is no longer active. Ask the agent for a new one."

test("row 3258: a refused ListSessions while the Room list is ready still closes the secret form and drops the typed value", async t => {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const app = document.createElement("div")
  app.id = "app"
  document.body.append(app)
  const kernel = new FakeKernel(id("k1"))
  const send = kernel.send.bind(kernel) as (request: KernelRequest, extra?: unknown) => Promise<unknown>
  Object.assign(kernel, {
    send: async (request: KernelRequest, extra?: unknown) => {
      if ("ListSessions" in request) throw new Error("ListSessions refused")
      return send(request, extra)
    },
  })
  const navigator = startNavigator({
    directory: { list: async () => [{ kernelId: id("k1"), displayName: "build-box", issuer: "cloud", presence: "online" }], onChanged: () => () => {} },
    openKernelLink: () => kernel,
  })
  let stop = () => {}
  await act(async () => {
    stop = startSecretPage(document, { navigator, kernelId: id("k1"), interactionId: INTERACTION, look: defaultLook() })
  })
  await act(async () => { kernel.setStatus({ state: "ready", protocol: 1100 }) })
  t.after(async () => {
    await act(async () => { stop() })
    await navigator.close()
    app.remove()
    delete (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT
  })
  await act(async () => {
    kernel.emit({
      event: "passkey_prompts_changed",
      kernel_now_ms: 1,
      prompts: [{
        kind: "vault_secret", session_id: "kernel-access", interaction_id: INTERACTION, title: "Value for the Vault",
        message: "Claude Code asks for the value of Drill key, for api.example.com.",
        approve_choice_id: "secret", refuse_choice_id: "cancel", requested_at_ms: 1, expires_at_ms: 9_999_999_999_999,
      }],
    } as never)
  })
  const field = document.querySelector<HTMLInputElement>("input[type=password]")
  assert.ok(field !== null, "secret form opens with password input")
  await act(async () => { field.value = CANARY })
  await act(async () => {
    kernel.emit({ event: "passkey_prompts_changed", kernel_now_ms: 2, prompts: [] } as never)
    await new Promise(resolve => setTimeout(resolve, 20))
  })
  assert.equal(document.querySelector(".interaction-message")?.textContent, EXPIRED)
  assert.ok(document.querySelector("input") === null, "form closes when prompt goes away even after ListSessions refusal")
  assert.ok(!document.documentElement.outerHTML.includes(CANARY), "typed value is gone from the page")
})

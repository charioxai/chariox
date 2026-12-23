// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import { localUiAccount } from "@chariox/ui-web-platform/local-ui-account"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { CloudAccount } from "./settings-cloud-account.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })

async function show(t: { after: (fn: () => Promise<void>) => void }, answers: unknown[], link: { linkUp?: () => Promise<void>; ready?: () => Promise<void> } = {}) {
  const account = localUiAccount({
    cloudOrigin: "https://cloud.example.test", changed: () => {}, wait: () => new Promise(() => {}),
    linkUp: link.linkUp ?? (async () => {}), ready: link.ready ?? (async () => {}),
    async request() { const next = answers.shift(); if (next instanceof Error) throw next; return next },
  })
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  await act(async () => { root.render(<CloudAccount account={account} />) })
  await settle()
  t.after(async () => { await act(async () => { root.unmount() }); host.remove() })
  return { host, press: async (action: string) => { await act(async () => { host.querySelector<HTMLElement>(`[data-action="${action}"]`)!.click() }); await settle() } }
}

test("Connect an account shows the code and the way to its approval page", async t => {
  const { host, press } = await show(t, [new Error("not linked"), { CloudRelayLoginStarted: { login: { device_code: "device", user_code: "ABCD-EFGH", verification_url: "https://cloud.example.test/activate?user_code=ABCD-EFGH", expires_at: "2099-01-01T00:00:00Z", interval_seconds: 5 } } }])
  await press("connect-account")
  assert.equal(host.querySelector("code")!.textContent, "ABCD-EFGH")
  assert.equal(host.querySelector<HTMLAnchorElement>('[data-action="open-approval"]')!.href, "https://cloud.example.test/activate?user_code=ABCD-EFGH")
  assert.match(host.textContent!, /cloud\.example\.test\/activate and enter the code/)
  await press("cancel-sign-in")
  assert.ok(host.querySelector('[data-action="connect-account"]'))
})

test("while this device's kernel is away the account is not claimed either way; a try to connect says what is wrong", async t => {
  let up = () => {}
  const { host, press } = await show(t, [new Error("not linked")], { linkUp: () => new Promise(resolve => { up = resolve }), ready: async () => { throw new Error("Could not reach Desk. Try again when it is back.") } })
  assert.equal(host.querySelector<HTMLElement>("[data-cloud-account]")!.dataset.cloudAccount, "checking")
  assert.ok(!host.querySelector("button"))
  up()
  await settle()
  await press("connect-account")
  assert.equal(host.querySelector('[role="alert"]')!.textContent, "Could not reach Desk. Try again when it is back.")
  assert.ok(!host.querySelector<HTMLButtonElement>('[data-action="connect-account"]')!.disabled, "it can be tried again")
})

test("Sign out asks first, and a refusal offers Try again", async t => {
  t.mock.method(console, "error", () => {})
  const { host, press } = await show(t, [{ CloudRelayStatus: { profile: { email: "owner@example.test", token_expires_at_ms: 1 } } }, new Error("503"), "CloudRelayLoggedOut"])
  assert.match(host.textContent!, /owner@example\.test/)
  await press("sign-out")
  assert.match(host.textContent!, /Rooms and agents stay/)
  assert.match(host.textContent!, /deletes the website sign-ins in this device's Browser app/)
  await press("confirm-sign-out")
  assert.match(host.querySelector('[role="alert"]')!.textContent!, /still signed in/)
  assert.equal(host.querySelector('[data-action="sign-out"]')!.textContent, "Try again")
  await press("sign-out")
  assert.equal(host.querySelector<HTMLElement>("[data-cloud-account]")!.dataset.cloudAccount, "finished")
})

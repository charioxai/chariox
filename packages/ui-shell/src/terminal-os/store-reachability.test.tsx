// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const ready = { state: "ready", protocol: 1041 } as const
const tile = "[data-desktop-builtin='store']"
const launched = "[data-launcher-builtin='store']"
const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

test("signed-out Store follows registry reachability, including an empty custom registry", async t => {
  const shell = await mount(t, {})
  const send = shell.kernel.send.bind(shell.kernel)
  let available = false
  shell.kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
    if (!("Store" in request)) return send<T>(request)
    if (!available) throw new Error("store_unavailable")
    return { Store: { result: { kind: "listed", store_url: "https://registry.example", apps: [] } } } as T
  }
  await act(async () => shell.kernel.setStatus(ready))
  await settle()
  assert.ok(!shell.doc.querySelector(tile), "unreachable Store hidden on desktop")
  await shell.click("[data-dock-item='apps']")
  assert.ok(!shell.doc.querySelector(launched), "unreachable Store hidden in Apps")
  await act(async () => shell.kernel.setStatus({ state: "reconnecting", reason: "Connection lost", networkOffline: true }))
  await settle()
  available = true
  await act(async () => shell.kernel.setStatus(ready))
  await settle()
  assert.ok(shell.doc.querySelector(tile))
  assert.ok(shell.doc.querySelector(launched))
  await shell.click(launched)
  await settle()
  assert.ok(shell.doc.querySelector("[data-store-window]"))
})

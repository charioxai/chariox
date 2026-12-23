// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

test("self-hosted Settings > Machines omits Cloud subsections and upsell", async t => {
  // Self-hosted: no Cloud enrollment, no Signed-in terminals, no Cloud machines acquisition.
  const selfHosted = await mount(t, {})
  await act(async () => { selfHosted.kernel.setStatus({ state: "ready", protocol: 1014 }) })
  await selfHosted.click("[data-dock-item='settings']")
  await selfHosted.click("[data-settings-section='machines']")
  await settle()
  assert.ok(selfHosted.doc.querySelector(".settings-kernels"), "OSS Settings > Machines renders kernel inventory")
  assert.ok(!selfHosted.doc.querySelector("[data-action='add-this-machine']"), "self-hosted without pairing setup has no Cloud Add this machine button")
  assert.doesNotMatch(selfHosted.doc.body.textContent ?? "", /Signed-in terminals/)
  assert.doesNotMatch(selfHosted.doc.body.textContent ?? "", /Cloud machines/)
  assert.doesNotMatch(selfHosted.doc.body.textContent ?? "", /Join Chariox Cloud to use this/)
  await selfHosted.dispose()

})

test("generic extensions.settings.sections appends ordered sections to Settings sidebar and renders them", async t => {
  const shell = await mount(t, {
    extensions: {
      settings: {
        sections: [
          { id: "ext-beta", label: "Beta tools", icon: "bolt", order: 20, render: () => <div data-ext-section="beta">Beta panel</div> },
          { id: "ext-alpha", label: "Alpha tools", icon: "grid", order: 10, render: ctx => <div data-ext-section="alpha">Alpha ({ctx.kernels.length})</div> },
        ],
      },
    },
  })
  await shell.click("[data-dock-item='settings']")
  await settle()
  const labels = [...shell.doc.querySelectorAll<HTMLElement>("[data-settings-section]")].map(el => el.dataset.settingsSection)
  const alphaIdx = labels.indexOf("ext-alpha")
  const betaIdx = labels.indexOf("ext-beta")
  assert.ok(alphaIdx >= 0 && betaIdx === alphaIdx + 1, "contributed Settings sections are sorted by order")

  await shell.click("[data-settings-section='ext-alpha']")
  assert.equal(shell.doc.querySelector("[data-ext-section='alpha']")?.textContent, "Alpha (1)")
  await shell.click("[data-settings-section='ext-beta']")
  assert.equal(shell.doc.querySelector("[data-ext-section='beta']")?.textContent, "Beta panel")
})

test("self-hosted Machines window renders only OSS tree", async t => {
  const selfHosted = await mount(t, {})
  await act(async () => { selfHosted.kernel.setStatus({ state: "ready", protocol: 1014 }) })
  await selfHosted.click("[data-desktop-builtin='machines']")
  await settle()
  assert.ok(selfHosted.doc.querySelector("[data-machines-view]"), "OSS Machines window renders")
  assert.ok(selfHosted.doc.querySelector("[data-machine-id]"), "OSS Machines window lists kernels")
  assert.ok(!selfHosted.doc.querySelector("[data-machines-tab='images']"), "OSS Machines window has no Images tab")
  assert.ok(!selfHosted.doc.querySelector("[aria-label='Rent a machine']"), "OSS Machines window has no Rent button")
  assert.ok(!selfHosted.doc.querySelector("[data-offload-machines]"), "OSS Machines window has no Offload section")
  assert.doesNotMatch(selfHosted.doc.body.textContent ?? "", /Join Chariox Cloud to use this/)
  await selfHosted.dispose()

})

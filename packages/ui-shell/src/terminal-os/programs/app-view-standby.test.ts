// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "@chariox/terminal-domain"
import type { DormantAppView } from "@chariox/app-view-host/client.mjs"

import {
  clearAppViewStandby,
  hasAppViewStandbyHint,
  scheduleAppViewStandby,
  takeAppViewStandby,
  type AppViewStandbySpec,
} from "./app-view-standby.js"
import { evictAppViewStandby } from "./app-view-standby-lifecycle.js"

const baseSpec = (overrides: Partial<AppViewStandbySpec> = {}): AppViewStandbySpec => ({
  hostUrl: "/assets/app-view-host/trusted-host.html",
  kernelId: "k1" as KernelId,
  installationId: "inst-mail",
  packageDigest: "sha256:" + "a".repeat(64),
  generation: "1",
  bundle: { manifest: "{}", inventory: "{}" },
  trust: { publisherId: "com.chariox", keyId: "k1", contentDigest: "sha256:" + "b".repeat(64), publicKey: "pk" },
  allowedOrigins: [],
  theme: { base: "light", look: "opal-light", tokens: { paper: "#fff" } },
  ...overrides,
})

function stubPrepare() {
  const created: { disposed: boolean; handle: DormantAppView }[] = []
  const prepare = () => {
    const rec: { disposed: boolean; handle: DormantAppView } = {
      disposed: false,
      handle: {
        ready: Promise.resolve(),
        isUsable: () => !rec.disposed,
        dispose: () => { rec.disposed = true },
      },
    }
    created.push(rec)
    return rec.handle
  }
  return { created, prepare }
}

test("Row 1600 Step 2: standby enforces LRU=1, exact key match, TTL eviction, and visibilitychange eviction", async t => {
  const ElProto = (document.defaultView!.Element.prototype as Element & { moveBefore?: unknown })
  const origMoveBefore = ElProto.moveBefore
  ElProto.moveBefore = function (node: Node) { this.appendChild(node) }
  t.after(() => {
    clearAppViewStandby(document)
    if (origMoveBefore === undefined) delete ElProto.moveBefore
    else ElProto.moveBefore = origMoveBefore
  })

  const { created, prepare } = stubPrepare()
  const mail = baseSpec()
  scheduleAppViewStandby(document, mail, { warmDelayMs: 0, ttlMs: 500, prepare })
  assert.equal(created.length, 1)
  assert.equal(hasAppViewStandbyHint(document, mail.kernelId, mail.installationId), true)

  // LRU = 1: warming a second App immediately disposes the first
  const calendar = baseSpec({ installationId: "inst-calendar" })
  scheduleAppViewStandby(document, calendar, { warmDelayMs: 0, ttlMs: 500, prepare })
  assert.equal(created.length, 2)
  assert.equal(created[0].disposed, true, "prior App standby must be evicted when another App warms")
  assert.equal(created[1].disposed, false)

  // Exact match takes once
  const hit = takeAppViewStandby(document, calendar)
  assert.equal(hit, created[1].handle)
  assert.equal(takeAppViewStandby(document, calendar), null, "standby entry is take-once")

  // Mismatch (e.g. App generation updated) evicts stale standby and returns null
  scheduleAppViewStandby(document, mail, { warmDelayMs: 0, ttlMs: 500, prepare })
  assert.equal(created.length, 3)
  assert.equal(takeAppViewStandby(document, baseSpec({ generation: "2" })), null)
  assert.equal(created[2].disposed, true, "generation mismatch must evict stale standby")

  // TTL eviction releases standby automatically
  scheduleAppViewStandby(document, mail, { warmDelayMs: 0, ttlMs: 30, prepare })
  assert.equal(created.length, 4)
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.equal(created[3].disposed, true, "standby must evict after TTL")

  // visibilitychange -> hidden evicts immediately
  scheduleAppViewStandby(document, mail, { warmDelayMs: 0, ttlMs: 5000, prepare })
  assert.equal(created.length, 5)
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" })
  document.dispatchEvent(new document.defaultView!.Event("visibilitychange"))
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" })
  assert.equal(created[4].disposed, true, "hidden tab must evict standby immediately")
})

test("Row 1600 Step 2: standby is a no-op when moveBefore is absent", t => {
  const ElProto = (document.defaultView!.Element.prototype as Element & { moveBefore?: unknown })
  const origMoveBefore = ElProto.moveBefore
  delete ElProto.moveBefore
  t.after(() => {
    clearAppViewStandby(document)
    if (origMoveBefore !== undefined) ElProto.moveBefore = origMoveBefore
  })

  const { created, prepare } = stubPrepare()
  scheduleAppViewStandby(document, baseSpec(), { warmDelayMs: 0, ttlMs: 500, prepare })
  assert.equal(created.length, 0, "must not allocate standby host when moveBefore is unavailable")
})

test("Row 1600 Step 2: hasAppViewStandbyHint checks theme and evictAppViewStandby cancels active standby and pending warmTimer", async t => {
  const ElProto = (document.defaultView!.Element.prototype as Element & { moveBefore?: unknown })
  const origMoveBefore = ElProto.moveBefore
  ElProto.moveBefore = function (node: Node) { this.appendChild(node) }
  t.after(() => {
    clearAppViewStandby(document)
    if (origMoveBefore === undefined) delete ElProto.moveBefore
    else ElProto.moveBefore = origMoveBefore
  })

  const { created, prepare } = stubPrepare()
  const lightMail = baseSpec()
  const darkTheme = { base: "dark" as const, look: "opal-dark", tokens: { paper: "#111" } }
  scheduleAppViewStandby(document, lightMail, { warmDelayMs: 0, ttlMs: 5000, prepare })
  assert.equal(created.length, 1)
  assert.equal(hasAppViewStandbyHint(document, lightMail.kernelId, lightMail.installationId, lightMail.theme), true)
  assert.equal(hasAppViewStandbyHint(document, lightMail.kernelId, lightMail.installationId, darkTheme), false, "theme mismatch must not suppress preloadAppHost")

  // Shell-root eviction (screen lock/blank or look change while App is closed) disposes resident standby
  evictAppViewStandby(document)
  assert.equal(created[0].disposed, true, "evictAppViewStandby must dispose active dormant shell even when AppViewWindow is unmounted")
  assert.equal(document.querySelector("[data-app-view-standby]"), null)

  // Shell teardown (sign-out) cancels a pending post-close warmTimer so no orphaned standby mounts afterward
  scheduleAppViewStandby(document, lightMail, { warmDelayMs: 30, ttlMs: 5000, prepare })
  evictAppViewStandby(document)
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.equal(created.length, 1, "evictAppViewStandby after unmount must cancel pending warmTimer")
})

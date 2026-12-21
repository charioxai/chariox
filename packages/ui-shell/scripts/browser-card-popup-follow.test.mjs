// Row 1449: verify watchCardPopups serializes state polls (never overlapping or applying
// out-of-order stale tab lists that close an open OAuth popup) and deduplicates unchanged
// popup updates across ticks.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadCardPopupFollow() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/card-popup-follow.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
  })
  const code = built.outputFiles[0].text
  return import(`data:text/javascript;base64,${Buffer.from(code, "utf8").toString("base64")}`)
}

test("Row 1449: watchCardPopups keeps state reads single-flight so slow replies cannot overlap or revert an open popup", async t => {
  t.mock.timers.enable({ apis: ["setTimeout", "setInterval"] })
  const { watchCardPopups } = await loadCardPopupFollow()

  const pending = []
  const client = {
    send() {
      return new Promise(resolve => { pending.push(resolve) })
    },
  }
  const updates = []
  const stop = watchCardPopups(client, "tab-main", 3, popup => updates.push(popup))
  try {
    assert.equal(pending.length, 1, "initial state read starts immediately")

    // Advance 6 seconds while the first state read is still in flight over a slow link.
    t.mock.timers.tick(6000)
    assert.equal(pending.length, 1, "slow state read must not overlap with new interval ticks")

    // First read finishes with an active OAuth popup.
    pending.shift()({
      KernelBrowser: {
        result: {
          generation: 3,
          active_tab_id: "tab-popup",
          tabs: [
            { tab_id: "tab-main", document_id: "d-main", url: "https://app.example" },
            { tab_id: "tab-popup", opener_tab_id: "tab-main", document_id: "d-pop", url: "https://auth.example/login" },
          ],
        },
      },
    })
    await Promise.resolve()
    await Promise.resolve()
    assert.deepEqual(updates, [{ tab_id: "tab-popup", document_id: "d-pop", url: "https://auth.example/login" }])

    // Next read is scheduled 2000ms after the previous read settled.
    t.mock.timers.tick(1999)
    assert.equal(pending.length, 0)
    t.mock.timers.tick(1)
    assert.equal(pending.length, 1)

    // Identical popup state must not emit redundant updates.
    pending.shift()({
      KernelBrowser: {
        result: {
          generation: 3,
          active_tab_id: "tab-popup",
          tabs: [
            { tab_id: "tab-main", document_id: "d-main", url: "https://app.example" },
            { tab_id: "tab-popup", opener_tab_id: "tab-main", document_id: "d-pop", url: "https://auth.example/login" },
          ],
        },
      },
    })
    await Promise.resolve()
    await Promise.resolve()
    assert.equal(updates.length, 1, "unchanged popup metadata must not emit redundant updates")

    // Popup closes -> emits null once.
    t.mock.timers.tick(2000)
    assert.equal(pending.length, 1)
    pending.shift()({
      KernelBrowser: {
        result: {
          generation: 3,
          active_tab_id: "tab-main",
          tabs: [{ tab_id: "tab-main", document_id: "d-main", url: "https://app.example" }],
        },
      },
    })
    await Promise.resolve()
    await Promise.resolve()
    assert.deepEqual(updates, [
      { tab_id: "tab-popup", document_id: "d-pop", url: "https://auth.example/login" },
      null,
    ])
  } finally {
    stop()
  }

  // After stop(), no further polls are scheduled.
  t.mock.timers.tick(10_000)
  assert.equal(pending.length, 0)
})

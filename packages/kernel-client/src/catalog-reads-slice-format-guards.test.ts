import assert from "node:assert/strict"
import test from "node:test"
import { captureKernelCatalogRead, KernelCatalogReads } from "./kernel-catalog-reads.js"
import { formatSliceProviderList } from "./slice-format.js"

test("KernelCatalogReads and captureKernelCatalogRead tolerate non-serializable requests and flush waiters on clear", async () => {
  const circular: Record<string, unknown> = {}
  circular.self = circular
  const req = { GetProviderCatalog: circular }

  assert.equal(captureKernelCatalogRead(req), req)

  const reads = new KernelCatalogReads()
  let sent = 0
  const result = await reads.run(req, "scope-1", async () => {
    sent += 1
    return "ok"
  })
  assert.equal(result, "ok")
  assert.equal(sent, 1)

  const release = reads.hold()
  const blocked = reads.run({ GetProviderCatalog: {} }, "scope-1", async () => "late")
  reads.clear()
  release()
  await assert.rejects(blocked, /cancelled/)
})

test("formatSliceProviderList clamps negative, zero, and non-finite limits", () => {
  assert.equal(formatSliceProviderList(["codex", "claude", "gemini"], -1), "+3 more")
  assert.equal(formatSliceProviderList(["codex", "claude", "gemini"], 0), "+3 more")
  assert.equal(formatSliceProviderList(["codex", "claude", "gemini"], Number.NaN), "codex, claude, gemini")
  assert.equal(formatSliceProviderList(["codex", "claude", "gemini"], 2.9), "codex, claude, +1 more")
})

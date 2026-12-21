import assert from "node:assert/strict"
import test from "node:test"
import { formatPromptUsageMeta } from "./prompt-meta.js"
import { resolveProviderModelContextLimit } from "./prompt-provider-selection.js"
import {
  providerLoginName,
  providerLoginProblem,
  safeProviderLoginUrl,
} from "./provider-login-projection.js"

test("formatPromptUsageMeta rejects non-finite token totals and clamps invalid barWidth", () => {
  assert.equal(formatPromptUsageMeta(Number.NaN, 10, 100, 10), null)
  assert.equal(formatPromptUsageMeta(Number.POSITIVE_INFINITY, 10, 100, 10), null)

  const negBar = formatPromptUsageMeta(100, 50, 100, -5)
  assert.deepEqual(negBar, {
    tokensLabel: "100 tok",
    usagePercent: 50,
    usageLabel: "50%",
    barFilled: "",
    barEmpty: "",
  })

  const nanBar = formatPromptUsageMeta(100, Number.NaN, 100, Number.NaN)
  assert.equal(nanBar?.usagePercent, null)
  assert.equal(nanBar?.barEmpty.length, 10)

  const hugeBar = formatPromptUsageMeta(100, 50, 100, Number.POSITIVE_INFINITY)
  assert.equal(hugeBar?.barFilled.length, 5)
  assert.equal(hugeBar?.barEmpty.length, 5)
})

test("resolveProviderModelContextLimit rejects prototype model keys and non-finite limits", () => {
  const catalog = {
    all: [{
      id: "openai",
      models: {
        "gpt-5": { limit: { context: 128_000 } },
        "bad-limit": { limit: { context: Number.POSITIVE_INFINITY } },
      },
    }],
  }
  assert.equal(resolveProviderModelContextLimit(catalog, "openai", "gpt-5"), 128_000)
  assert.equal(resolveProviderModelContextLimit(catalog, "openai", "toString"), null)
  assert.equal(resolveProviderModelContextLimit(catalog, "openai", "bad-limit"), null)
  assert.equal(resolveProviderModelContextLimit(null as unknown as typeof catalog, "openai", "gpt-5"), null)
})

test("provider-login-projection guards prototype provider names, non-string base64, and control chars in URLs", () => {
  assert.equal(providerLoginName("toString"), "toString")
  assert.equal(providerLoginName("codex"), "ChatGPT")
  assert.equal(providerLoginProblem(null as unknown as string, true), null)
  assert.equal(providerLoginProblem("", true), null)
  assert.equal(safeProviderLoginUrl("https://auth.example.test/ok\n"), null)
  assert.equal(safeProviderLoginUrl("https://auth.example.test/ok\x00"), null)
  assert.equal(safeProviderLoginUrl("https://auth.example.test/ok"), "https://auth.example.test/ok")
})

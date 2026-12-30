// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Batch 7 (#48 DictationModelMenu): stay quiet during fast size check (< loaderDelayMs) instead of flashing "(checking the size…)".
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelDictation, KernelId } from "@chariox/terminal-domain"
import { loaderDelayMs } from "./programs/files/delayed-loading-mark.js"
import { DictationModelMenu } from "./dictation-model-menu.js"

const flush = () => act(async () => { await new Promise(r => setTimeout(r, 0)) })

test("DictationModelMenu does not flash checking-the-size on fast open, shows it only after loaderDelayMs, and clears once status resolves", async () => {
  let resolveStatus!: (value: unknown) => void
  const dictation = {
    status: () => new Promise(res => { resolveStatus = res }),
    setService: async () => { throw new Error("unused") },
    downloadModel: async () => { throw new Error("unused") },
  } as unknown as KernelDictation

  const trigger = document.createElement("button")
  const host = document.createElement("div")
  document.body.appendChild(trigger)
  document.body.appendChild(host)
  const root = createRoot(host)

  await act(async () => {
    root.render(
      <DictationModelMenu
        trigger={trigger}
        dictation={dictation}
        kernelId={"k1" as KernelId}
        close={() => {}}
        ready={() => {}}
        chosen={() => {}}
        settings={() => {}}
      />,
    )
  })
  await flush()

  const text = () => document.body.textContent ?? ""
  assert.doesNotMatch(text(), /checking the size/, "fast open does not flash '(checking the size…)'")

  await act(async () => { await new Promise(r => setTimeout(r, loaderDelayMs + 40)) })
  await flush()
  assert.match(text(), /checking the size/, "slow check shows '(checking the size…)' after loaderDelayMs")

  await act(async () => {
    resolveStatus({
      configured: false,
      service: "local",
      keyState: "notRequired",
      vaultKey: null,
      modelId: "whisper-base",
      modelSizeBytes: 142_000_000,
      model: { state: "notDownloaded" },
      languages: ["en"],
      autoDetect: false,
      languagesChosen: true,
      better: null,
    })
  })
  await flush()
  assert.match(text(), /downloads 135 MiB/)
  assert.doesNotMatch(text(), /checking the size/)

  await act(async () => root.unmount())
  host.remove()
  trigger.remove()
})

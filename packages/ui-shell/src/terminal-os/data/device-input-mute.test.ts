// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId } from "@chariox/terminal-domain"
import { readKernelDefaultInputMuted, unmuteKernelDefaultInput } from "./device-input-mute.js"

const k1 = "k-1" as KernelId

test("row 2046: device-input-mute data helpers read and unmute default input and return false without requestKernel", async () => {
  assert.equal(await readKernelDefaultInputMuted(undefined, k1), false)
  assert.equal(await unmuteKernelDefaultInput({}, k1), false)

  let muted = true
  const seen: string[] = []
  const navigator = {
    requestKernel: async (_id: KernelId, req: Record<string, unknown>) => {
      const cmd = (req.Device as { command?: { op?: string; action?: string; muted?: boolean } } | undefined)?.command
      seen.push(`${cmd?.op}:${cmd?.action}`)
      if (cmd?.action === "set_muted") muted = Boolean(cmd.muted)
      return {
        Device: {
          result: {
            op: "sound",
            sound: {
              outputs: [],
              inputs: [{ id: 1, name: "Built-in Mic", default: true, volume_percent: 80, muted }],
            },
          },
        },
      }
    },
  }

  assert.equal(await readKernelDefaultInputMuted(navigator as never, k1), true)
  assert.equal(await unmuteKernelDefaultInput(navigator as never, k1), true)
  assert.equal(await readKernelDefaultInputMuted(navigator as never, k1), false)
  assert.ok(seen.includes("sound:status"))
  assert.ok(seen.includes("sound:set_muted"))
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import { integratedProtocolVersion } from "./integrated-protocol-version.js"
// coordinator-assigned Goal/compact-task contract.
export const goalMinimumProtocolVersion = integratedProtocolVersion

export function requireGoalProtocol(request: unknown, version: number | null | undefined): void {
  if (!request || typeof request !== "object" || Array.isArray(request)) return
  const value = request as Record<string, unknown>
  const goal = (prompt: unknown) => typeof prompt === "string" && /^\/goal(?:\s|$)/.test(prompt.trim())
  const single = value.SubmitPrompt as { prompt?: unknown } | undefined
  const batch = value.SubmitPrompts as { prompts?: readonly { prompt?: unknown }[] } | undefined
  if (!goal(single?.prompt) && !(Array.isArray(batch?.prompts) && batch.prompts.some(item => goal(item?.prompt)))) return
  if (typeof version !== "number" || !Number.isInteger(version) || version < goalMinimumProtocolVersion) {
    throw new Error(`Goal controls require protocol ${goalMinimumProtocolVersion} or newer (this kernel: ${version ?? "unknown"}). Upgrade the kernel and reconnect.`)
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The one sentence a slice shows while its machine starts it, and the one that says why a start failed.
import { plainFailureText, type SliceRecord } from "@chariox/terminal-domain"
import { sliceFailureReason } from "../data/slice-failure.js"
import type { SliceStart } from "../data/use-slices.js"
import { formatElapsed } from "../pane-tick.js"

/** `start` is what the machine reported last; undefined until it has answered. */
export function sliceStartSentence(start: SliceStart | undefined, nowMs: number): string {
  if (!start) return "The machine is starting it."
  const soFar = `${formatElapsed(nowMs - start.sinceMs)} so far.`
  const now = start.activity ? ` Now: ${start.activity}` : ""
  if (start.step === "building") return `The machine is building the slice’s system first. This can take hours. ${soFar}${now}`
  if (start.step === "loading") return `The machine is loading the slice’s system first. ${soFar}${now}`
  return `The machine is starting it. ${soFar}`
}

/** Why the last start failed, for a slice nobody has started since. */
export function sliceStartFailure(slice: SliceRecord, machineName?: string): string | null {
  if (slice.status !== "unhealthy" || slice.last_operation !== "start" || !slice.last_error) return null
  const reason = sliceFailureReason(slice.last_error, machineName) ?? plainFailureText(slice.last_error, "")
  return reason ? `The last start failed: ${reason}` : "The last start failed. Open the slice to read its log."
}

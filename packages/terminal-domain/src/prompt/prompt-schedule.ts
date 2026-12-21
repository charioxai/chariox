// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export function promptSchedule(prompt: string) {
  const [command, minutesText = "", ...words] = prompt.trim().split(/\s+/)
  if (command !== "/wait-in" && command !== "/wait-every") return null
  const minutes = Number(minutesText), seconds = Math.max(1, Math.round(minutes * 60))
  if (!minutesText || !Number.isFinite(minutes) || minutes <= 0 || !Number.isSafeInteger(seconds)) throw new Error(`usage: ${command} <minutes> [prompt]`)
  return { source: { kind: "schedule" as const, trigger: { kind: "interval" as const, every_seconds: seconds }, repeat: command === "/wait-in" ? "once" as const : "every" as const, overlap_policy: "skip" as const, ...(command === "/wait-every" ? { max_runs: null } : {}) }, busy_policy: "queue" as const, ...(words.length ? { prompt: words.join(" ") } : {}) }
}

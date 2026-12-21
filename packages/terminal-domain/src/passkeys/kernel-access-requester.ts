// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Protocol 470: identity established by the kernel from the local OS. */
export type KernelAccessRequester = {
  readonly executable: string
  readonly pid: number
  readonly process_start_id: string
  readonly process_exec_version: number
  readonly provider_harness?: "codex" | "claude" | "opencode" | "antigravity" | null
}

export function kernelAccessRequester(value: unknown): KernelAccessRequester | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value)) return undefined
  const v = value as Record<string, unknown>
  const uint32 = (n: unknown): n is number => typeof n === "number" && Number.isInteger(n) && n >= 0 && n <= 0xffff_ffff
  if (typeof v.executable !== "string" || !v.executable.trim() || !uint32(v.pid) || v.pid === 0
    || typeof v.process_start_id !== "string" || !/^\d+$/.test(v.process_start_id)
    || !uint32(v.process_exec_version)
    || (v.provider_harness != null && !["codex", "claude", "opencode", "antigravity"].includes(v.provider_harness as string))) return undefined
  return { executable: v.executable, pid: v.pid, process_start_id: v.process_start_id,
    process_exec_version: v.process_exec_version,
    ...(v.provider_harness != null ? {provider_harness: v.provider_harness as KernelAccessRequester["provider_harness"]} : {}) }
}

/** Quote the whole executable and make control/bidi characters visible. React
 * then escapes the resulting text; executable names never supply UI labels. */
export function kernelAccessRequesterLabels(requester: KernelAccessRequester): readonly string[] {
  const harness = requester.provider_harness === "codex" ? "Codex"
    : requester.provider_harness === "claude" ? "Claude Code"
    : requester.provider_harness === "opencode" ? "OpenCode"
    : requester.provider_harness === "antigravity" ? "Antigravity" : "External program"
  const executable = JSON.stringify(requester.executable).replace(/[\u007f-\u009f\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/g,
    char => `\\u${char.charCodeAt(0).toString(16).padStart(4, "0")}`)
  return [`Requester: ${harness} · PID ${requester.pid}`, `Executable: ${executable}`,
    `Process start: ${requester.process_start_id} · Exec version: ${requester.process_exec_version}`]
}

/** The requester as one short name for a card's origin, e.g. "External program (PID 88)". */
export function kernelAccessRequesterName(requester: KernelAccessRequester): string | null {
  return kernelAccessRequesterLabels(requester)[0]?.replace(/^Requester:\s*/, "").replace(/\s*·\s*PID\s+(\d+)$/, " (PID $1)") ?? null
}

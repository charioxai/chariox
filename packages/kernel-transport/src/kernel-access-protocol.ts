// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
const integratedProtocolVersion = 513
/** Mapped KA milestones; these consume the kernel contract, not new shapes. */
export const kernelAccessMinimumProtocolVersion = 412
export const kernelSudoMinimumProtocolVersion = 413
export const kernelExternalSudoMinimumProtocolVersion = 415
// Window fields arrived before this client's integrated dispatch contract.
export const kernelSudoWindowFieldsMinimumProtocolVersion = 484
export const kernelSudoWindowsMinimumProtocolVersion = integratedProtocolVersion
export const kernelScopedAccessMinimumProtocolVersion = 451
export const kernelAccessRequesterMinimumProtocolVersion = 470
// The first kernel whose access prompts carry a grant term (allocated 614 by the external agents union).
export const kernelAccessTermMinimumProtocolVersion = 614

export function supportsKernelAccessProtocol(version: number | null | undefined, minimum: number): boolean {
  return typeof version === "number" && Number.isInteger(version) && version >= minimum
}

export function kernelAccessRequestMinimum(request: unknown): number | null {
  if (!request || typeof request !== "object" || Array.isArray(request)) return null
  const value = request as Record<string, unknown>
  const decision = value.RespondToInteraction as { session_id?: unknown; choice_id?: unknown } | undefined
  if (decision?.session_id === "kernel-access") return decision.choice_id === "refuse"
    ? kernelScopedAccessMinimumProtocolVersion : kernelAccessRequesterMinimumProtocolVersion
  if ("ListKernelAccessGrants" in value || "RevokeKernelAccessGrant" in value) return kernelAccessMinimumProtocolVersion
  if ("ExtendKernelSudo" in value) return kernelSudoWindowsMinimumProtocolVersion
  if ("RequestKernelSudo" in value) return kernelExternalSudoMinimumProtocolVersion
  const sudo = (prompt: unknown) => typeof prompt === "string" && /^\/sudo(?:\s|$)/.test(prompt.trim())
  const single = value.SubmitPrompt as { prompt?: unknown } | undefined
  const batch = value.SubmitPrompts as { prompts?: readonly { prompt?: unknown }[] } | undefined
  if (sudo(single?.prompt) || (Array.isArray(batch?.prompts) && batch.prompts.some(item => sudo(item?.prompt)))) return kernelSudoWindowsMinimumProtocolVersion
  return null
}

export function requireKernelAccessProtocol(version: number | null | undefined, minimum = kernelAccessMinimumProtocolVersion): void {
  if (!supportsKernelAccessProtocol(version, minimum)) {
    throw new Error(`Machine access requires protocol ${minimum} or newer (this machine: ${version ?? "unknown"}). Upgrade the machine and reconnect.`)
  }
}

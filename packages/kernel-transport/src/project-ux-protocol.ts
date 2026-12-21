// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// OWNER-13/15/19: coordinator-assigned project/workspace contract.
export const projectUxMinimumProtocolVersion = 542
const projectRemoteJobsMinimumProtocolVersion = 1013

export function requireProjectUxProtocol(request: unknown, version: number | null | undefined): void {
  if (!request || typeof request !== "object") return
  const value = request as Record<string, unknown>
  const selection = (value.CreateSession as { project_selection?: { kind?: string; name?: unknown } } | undefined)?.project_selection
  // Existing-project launches stay open on older kernels: same-workspace works since 520 and
  // a cross-workspace assignment is refused by that kernel with its own clear error.
  const policy = (value.GetRemoteJobPolicy ?? value.SetRemoteJobPolicy) as { project?: boolean } | undefined
  const minimum = policy?.project === true ? projectRemoteJobsMinimumProtocolVersion
    : "SetProjectPinned" in value || (selection?.kind === "new" && selection.name !== undefined) ? projectUxMinimumProtocolVersion
    : null
  if (minimum === null) return
  if (version == null) throw new Error("The kernel protocol was not reported. Reconnect and try the Project action again.")
  if (!Number.isInteger(version) || version < minimum) {
    throw new Error(`Project actions require kernel protocol ${minimum} or newer (this kernel: ${version ?? "unknown"}). Upgrade the kernel and reconnect.`)
  }
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// numbered ownership and portability request contract.
export const kernelOwnershipMinimumProtocolVersion = 491
const requests = new Set(["CloudRelayStatus", "StartCloudRelayLogin", "PollCloudRelayLogin", "LogoutCloudRelay", "ConnectCloudRelay", "IssueCloudRelayClientToken", "ResolveKernelClientConnection", "PreflightProviderAccountPortability"])

export function requireKernelOwnershipProtocol(request: unknown, version: number | null | undefined): void {
  if (!request || typeof request !== "object" || Array.isArray(request)) return
  const keys = Object.keys(request)
  if (keys.length !== 1 || !requests.has(keys[0]!)) return
  if (version == null || !Number.isInteger(version) || version < kernelOwnershipMinimumProtocolVersion) {
    throw new Error(`Kernel ownership requires protocol ${kernelOwnershipMinimumProtocolVersion} or newer (this kernel: ${version ?? "unknown"}). Upgrade the kernel and reconnect.`)
  }
}

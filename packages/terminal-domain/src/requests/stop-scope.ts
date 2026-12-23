// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Row 868: from local protocol 1024 a Stop names what the person approved it to end (`expected_stop_ends`), and the kernel cancels nothing once that changed, answering `StopScopeChanged`. */
export const STOP_SCOPE_MINIMUM_PROTOCOL_VERSION = 1024

export function supportsStopScope(protocolVersion: number | null | undefined): boolean {
  return typeof protocolVersion === "number" && protocolVersion >= STOP_SCOPE_MINIMUM_PROTOCOL_VERSION
}

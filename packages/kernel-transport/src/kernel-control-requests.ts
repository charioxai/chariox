// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export function getDaemonHealthRequest() {
  return { GetDaemonHealth: null }
}

export function exportDebugBundleRequest(
  sessionId: string,
  options: {
    readonly bundleLabel?: string | null
    readonly limit?: number | null
  } = {},
) {
  return {
    ExportDebugBundle: {
      session_id: sessionId,
      bundle_label: options.bundleLabel ?? null,
      limit: options.limit ?? null,
    },
  }
}

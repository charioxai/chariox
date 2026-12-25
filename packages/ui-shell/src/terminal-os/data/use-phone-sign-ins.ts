// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useMemo } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { startPhoneSignIns, type PhoneSignIns } from "@chariox/terminal-domain/phone-sign-ins"

/** Data-plane client for phone sign-in management on the phone's own machine. */
export function usePhoneSignInsClient(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId): PhoneSignIns {
  return useMemo(() => startPhoneSignIns(request => navigator.requestKernel(kernelId, request)), [navigator, kernelId])
}

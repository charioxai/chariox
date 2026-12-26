// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer hook wiring the phone sign-ins controller to a kernel link.
import { useMemo } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { startPhoneSignIns } from "@chariox/terminal-domain/phone-sign-ins"

export function usePhoneSignInsClient(navigator: Pick<Navigator, "requestKernel">, kernelId: KernelId) {
  return useMemo(() => startPhoneSignIns(request => navigator.requestKernel(kernelId, request)), [navigator, kernelId])
}

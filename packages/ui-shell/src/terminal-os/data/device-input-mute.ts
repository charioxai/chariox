// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { readDefaultInputMuted, unmuteDefaultInput } from "@chariox/terminal-domain/device"

type MaybeKernelRequester = { readonly requestKernel?: Navigator["requestKernel"] | undefined }

/** Reads whether the machine's default microphone input is currently muted. */
export function readKernelDefaultInputMuted(navigator: MaybeKernelRequester | undefined, kernelId: KernelId): Promise<boolean> {
  const requestKernel = navigator?.requestKernel
  if (!requestKernel) return Promise.resolve(false)
  return readDefaultInputMuted((id, req) => requestKernel(id, req), kernelId)
}

/** Unmutes the machine's default microphone input through the data layer. */
export function unmuteKernelDefaultInput(navigator: MaybeKernelRequester | undefined, kernelId: KernelId): Promise<boolean> {
  const requestKernel = navigator?.requestKernel
  if (!requestKernel) return Promise.resolve(false)
  return unmuteDefaultInput((id, req) => requestKernel(id, req), kernelId)
}

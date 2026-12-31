// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer helper to start a manually stopped App worker from the App window's recovery button (row 2978).
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { controlAppWorkerRequest } from "@chariox/terminal-domain/passkeys/app-install-follow"

export async function startStoppedAppWorker(
  navigator: Navigator,
  kernelId: KernelId,
  installationId: string,
): Promise<void> {
  await navigator.requestKernel(kernelId, controlAppWorkerRequest(installationId, "start"))
}

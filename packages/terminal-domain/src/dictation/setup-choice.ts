// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clientStorageChoiceKey } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"

/** Choosing a setup path dismisses its menu on this device, even if setup is finished later in Settings. */
export const dictationSetupKey = (principal: string, kernelId: KernelId) => clientStorageChoiceKey(
  `chariox.os.v1.dictation-setup:${encodeURIComponent(principal)}:${encodeURIComponent(kernelId)}`,
  ["chosen"],
)

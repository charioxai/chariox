// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { clientStorageChoiceKey, type ClientStorage } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"

/** Persisted per-principal mute state for the prompt bar speaker toggle (defaults to muted). */
export const promptSoundKey = (principal: string) => clientStorageChoiceKey(
  `chariox.os.v1.prompt-sound.${encodeURIComponent(principal)}`,
  ["audible", "muted"],
)

/** Choosing a voice setup path dismisses the first-use menu on this device. */
export const voiceSetupKey = (principal: string, kernelId: KernelId) => clientStorageChoiceKey(
  `chariox.os.v1.voice-setup:${encodeURIComponent(principal)}:${encodeURIComponent(kernelId)}`,
  ["chosen"],
)

export type VoiceBargeInChoice = "enabled" | "disabled"

/** Persisted per-principal conversation barge-in preference (defaults to disabled; v2 ignores stale v1 defaults). */
export const voiceBargeInKey = (principal: string) => clientStorageChoiceKey(
  `chariox.os.v2.voice-barge-in.${encodeURIComponent(principal)}`,
  ["enabled", "disabled"] as const,
)

const bargeInListeners = new Set<(principal: string, choice: VoiceBargeInChoice) => void>()

export function readVoiceBargeInEnabled(storage: ClientStorage, principal: string): boolean {
  return storage.read(voiceBargeInKey(principal)) === "enabled"
}

export function notifyVoiceBargeInChanged(principal: string, choice: VoiceBargeInChoice): void {
  for (const listener of [...bargeInListeners]) listener(principal, choice)
}

export function onVoiceBargeInChanged(listener: (principal: string, choice: VoiceBargeInChoice) => void): () => void {
  bargeInListeners.add(listener)
  return () => { bargeInListeners.delete(listener) }
}

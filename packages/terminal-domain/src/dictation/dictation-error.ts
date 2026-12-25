// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type DictationServiceFailure = "kernelUnreachable" | "kernelOutdated" | "modelNeeded" | "transcriptionFailed" | "tooLong" | "noKey" | "vaultLocked" | "badKey" | "quota" | "network" | "serviceChanged" | "micMuted" | "mobileData" | "busy"

export class DictationServiceError extends Error {
  constructor(readonly failure: DictationServiceFailure, message: string) {
    super(message)
    this.name = "DictationServiceError"
  }
}

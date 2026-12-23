// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
export type BrowserAuthenticationGeneration = number

/**
 * One monotonically increasing fence is shared by every client owner and the
 * transport state it owns. A generation is advanced once for an authentication
 * change; consumers may then use the same value to reject stale async work.
 */
export class BrowserAuthenticationGenerationFence {
  private generationValue: BrowserAuthenticationGeneration = 0

  current(): BrowserAuthenticationGeneration {
    return this.generationValue
  }

  advance(): BrowserAuthenticationGeneration {
    this.generationValue += 1
    return this.generationValue
  }

  advanceTo(generation: BrowserAuthenticationGeneration): BrowserAuthenticationGeneration {
    if (Number.isSafeInteger(generation) && generation > this.generationValue) {
      this.generationValue = generation
    }
    return this.generationValue
  }
}

export const staleBrowserAuthenticationGenerationMessage =
  "stale browser authentication generation"

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** The pauses between attempts to reach something that is not answering: each failure waits longer, up to the last pause. */
const growingRetryDelaysMs: readonly number[] = [1_000, 2_000, 4_000, 8_000, 15_000]

/** The pause after the given number of failures in a row (at least one). */
export const retryDelayAfter = (failures: number): number => growingRetryDelaysMs[Math.min(failures, growingRetryDelaysMs.length) - 1]!

/**
 * The pauses before a kernel link that failed is opened again: each failure waits twice as long, up to one minute.
 * A relay that drops new connections is not helped by a page that asks again every few seconds.
 */
export const kernelLinkRetryDelaysMs: readonly number[] = [2_000, 4_000, 8_000, 16_000, 32_000, 60_000]

/** Adds up to a quarter of the pause on top, so links that failed together do not retry together. */
export const withRetryJitter = (delayMs: number, random: () => number = Math.random): number => delayMs + Math.floor(random() * delayMs * 0.25)

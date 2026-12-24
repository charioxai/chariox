// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

/**
 * Matches what takes no input: an inert part of the page, and everything behind the lock screen. The locked shell is not inert, because
 * the browser then works out the look of every window anew at each lock and each unlock; its style sheet skips its contents instead.
 */
export const OUT_OF_USE = '[inert], [data-shell-locked="true"]'

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** A short transport interruption keeps the last good indication. */
export const connectionGraceMs = 5_000
/** Offline needs sustained silence and repeated failed connection attempts. */
export const connectionOfflineMs = 30_000
export const connectionOfflineAttempts = 2
/**
 * A kernel whose link was ready stays chosen, with its last values, this long after the link dropped: Cloud itself waits a minute for a
 * heartbeat (RELAY_TARGET_HEARTBEAT_TTL_MS, apps/api/src/relay/target-freshness.ts). It is also how long a remembered "online" is
 * trusted on a new page; an older one is only "checking".
 */
export const lastKnownKernelMs = 60_000

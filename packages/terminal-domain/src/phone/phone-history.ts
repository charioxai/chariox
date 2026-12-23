// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The decoder of the Phone window's call log (`phone.history`, data/window-resources.ts), on its own so that loading the window resources'
// decoders does not bring the Phone window's client.
import { mergeValue } from "../data/merge.js"
import type { ResourceDecoder } from "../data/resource.js"
import { listOf } from "../data/sanitize.js"
import { callSnapshotOf, type CallSnapshot } from "./kernel-phone.js"

/** Keeps the kernel's newest-first order on live updates instead of appending new calls at the bottom (row 1241). */
export const phoneHistoryDecoder: ResourceDecoder<readonly CallSnapshot[]> = {
  sanitize: value => listOf(value, callSnapshotOf),
  merge: mergeValue,
}

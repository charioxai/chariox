// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk } from "./deferred-chunk.js"

/** The phone header bar loads only on compact viewports; `useDeferredChunk` renders it immediately once loaded without React's 300 ms Suspense holdback. */
export const phoneBarChunk = deferredChunk("phone-bar", () => import("./phone-bar.js"))

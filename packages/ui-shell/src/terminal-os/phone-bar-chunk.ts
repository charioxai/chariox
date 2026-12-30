// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk } from "./deferred-chunk.js"

/** The phone header bar loads only on compact viewports; `useDeferredChunk` renders it immediately once loaded without React's 300 ms Suspense holdback. */
export const phoneBarChunk = deferredChunk("phone-bar", () => import("./phone-bar.js"))
/** Where the prompt stands on a phone. */
export const phonePromptLayoutChunk = deferredChunk("phone-prompt-layout", () => import("./phone-prompt-layout.js"))

/** All that gives the page a phone's shape; done as well when a part of it cannot be loaded. */
export const loadPhoneLook = (): Promise<unknown> => Promise.allSettled([phoneBarChunk.load(), phonePromptLayoutChunk.load()])

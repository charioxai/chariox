// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk } from "./deferred-chunk.js"

/** Phone prompt placement styles and field dictation load on compact viewports; preloaded before first paint so the prompt bar never jumps. */
export const phonePromptLayoutChunk = deferredChunk("phone-prompt-layout", () => import("./phone-prompt-layout.js"))

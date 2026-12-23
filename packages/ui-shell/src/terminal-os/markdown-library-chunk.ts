// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"

/** markdown-it and DOMPurify load with the first markdown a page draws, never with the shell itself. */
const markdownLibrary = deferredChunk("markdown library", () => import("../markdown/markdown-library.js"))
export const loadMarkdownLibrary = markdownLibrary.load
export const useMarkdownLibrary = () => useDeferredChunk(markdownLibrary)

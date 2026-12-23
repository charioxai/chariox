// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { deferredChunk } from "../../deferred-chunk.js"

/** The Files browser chunk handle, shared so `ChunkedWindow` can fetch it in parallel with `program-windows.js` on a Files reload. */
export const filesBrowserChunk = deferredChunk("files-browser", () => import("./files-browser.js"))
export const loadFilesBrowser = filesBrowserChunk.load

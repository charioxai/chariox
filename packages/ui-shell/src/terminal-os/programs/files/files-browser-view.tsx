// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Files window and a Room's Files view draw: the browser itself, with its viewer and line target, is a chunk fetched when the
// first one is drawn, so a cold load that never shows Files does not download it. Uses `useDeferredChunk` rather than `<Suspense>` so
// React never holds back the first reveal for 300 ms after the loading fallback renders.
import { memo } from "react"
import { cachedViewMarks } from "../../../platform/os-view-cache-window.js"
import { ChunkLoadFailed } from "../../chunk-load-failed.js"
import { useDeferredChunk } from "../../deferred-chunk.js"
import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import type { FilesBrowserProps } from "./files-browser.js"
import { filesBrowserChunk, loadFilesBrowser } from "./files-browser-chunk.js"

export { loadFilesBrowser }

export const FilesBrowserView = memo(function FilesBrowserView(props: FilesBrowserProps) {
  const state = useDeferredChunk(filesBrowserChunk)
  if (state === "loading") {
    return props.ownWindow
      ? <div {...cachedViewMarks("files", false)} style={{ height: "100%" }}><DelayedLoadingMark /></div>
      : <DelayedLoadingMark />
  }
  if (state === "failed") {
    return <div className="workflow-settings" data-chunk-failed {...(props.ownWindow ? cachedViewMarks("files", true) : {})}><ChunkLoadFailed message="This window did not load." /></div>
  }
  return <state.FilesBrowser {...props} />
})

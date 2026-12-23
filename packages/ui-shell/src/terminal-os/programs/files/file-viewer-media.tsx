// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One mounted browser element per media revision. Its blob lives until the viewer discards the element.
import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { filePathRefusal, type FileInfo, type KernelFiles } from "@chariox/terminal-domain/files"

import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import { imageCapBytes, nameOf, pdfCapBytes } from "./file-viewer-shared.js"

export type MediaFormat = { readonly kind: "image"; readonly mime: string } | { readonly kind: "pdf" }

const pdfLoadTimeoutMs = 5_000

type Props = {
  readonly files: KernelFiles
  readonly path: string
  readonly info: FileInfo
  readonly format: MediaFormat
  readonly refreshing: boolean
  readonly ready: () => void
  readonly failed: (error: unknown) => void
  readonly undrawable: ReactNode
}

export const MediaView = memo(function MediaView({ files, path, info, format, refreshing, ready, failed, undrawable }: Props) {
  const [url, setUrl] = useState<string | null>(null)
  const [drawn, setDrawn] = useState<"waiting" | "drawn" | "fallback">("waiting")
  const ownedUrl = useRef<string | null>(null)
  const revoke = useCallback(() => {
    if (ownedUrl.current !== null) URL.revokeObjectURL(ownedUrl.current)
    ownedUrl.current = null
  }, [])
  useEffect(() => {
    const controller = new AbortController()
    let retry: ReturnType<typeof setTimeout> | undefined
    const read = async () => {
      try {
        const bytes = await files.readAll(path, info.size, format.kind === "image" ? imageCapBytes : pdfCapBytes, controller.signal)
        if (controller.signal.aborted) return
        ownedUrl.current = URL.createObjectURL(new Blob([bytes], { type: format.kind === "image" ? format.mime : "application/pdf" }))
        setUrl(ownedUrl.current)
      } catch (error) {
        if (controller.signal.aborted) return
        if (refreshing && !filePathRefusal(error)) {
          console.warn("Could not refresh the file preview; retrying.", error)
          retry = setTimeout(() => { void read() }, 1000)
        } else failed(error)
      }
    }
    void read()
    return () => {
      controller.abort()
      clearTimeout(retry)
      revoke()
    }
  }, [files, path, info, format, refreshing, failed, revoke])

  // Some PDF viewers never report a frame event. Start the deadline only after the blob frame mounts.
  useEffect(() => {
    if (!url || format.kind !== "pdf" || drawn !== "waiting") return
    const timeout = setTimeout(() => setDrawn(current => current === "waiting" ? "fallback" : current), pdfLoadTimeoutMs)
    return () => clearTimeout(timeout)
  }, [url, format.kind, drawn])

  useLayoutEffect(() => {
    if (drawn === "waiting") return
    if (drawn === "fallback") revoke()
    ready()
  }, [drawn, ready, revoke])

  if (!url) return <DelayedLoadingMark />
  if (drawn === "fallback") return <>{undrawable}</>
  const loaded = () => setDrawn(current => current === "waiting" ? "drawn" : current)
  const fallback = () => setDrawn(current => current === "waiting" ? "fallback" : current)
  const name = nameOf(path)
  return <>
    {format.kind === "image"
      ? <div className="files-viewer-image"><img src={url} alt={name} onLoad={loaded} onError={fallback} /></div>
      : <iframe className="files-viewer-pdf" src={url} title={name} onLoad={loaded} onErrorCapture={fallback} />}
    {drawn === "waiting" ? <div className="files-viewer-loading"><DelayedLoadingMark /></div> : null}
  </>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The viewer of the Files window: opens one file of a machine and shows it as what it is. The kernel reads and detects; this
// only draws, and says the kernel's own words when a file cannot be opened.
import { ActionButton } from "../../../design-system/ActionButton.js"
import { memo, useCallback, useContext, useEffect, useLayoutEffect, useRef, useState } from "react"
import { detectFormat, filePathRefusal, filesFileResource, type FileFormat, type FileInfo, type KernelFiles, type OpenedFile, type TextPage } from "@chariox/terminal-domain/files"

import { ActionControl } from "../../action-control.js"
import { useResource } from "../../data/use-resource.js"
import { OpenContactsContext } from "../../pane-turn-info.js"
import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import { PlaceholderView } from "../program-window.js"
import { MarkdownView } from "./file-viewer-markdown.js"
import { MediaView, type MediaFormat } from "./file-viewer-media.js"
import { messageOf, nameOf, previewFormat, typeLabel, useReportState, type ViewState } from "./file-viewer-shared.js"

import { sameRow, type RowIdentity, type ShownLine } from "./files-state.js"
import { TextView } from "./file-viewer-text.js"
import { byteLabel, dateLabel, type DetectFormat } from "./files-format.js"
import { pageBytesFor } from "./use-paged-text.js"

export { previewFormat }

export type DownloadRequest = { readonly path: string; readonly name: string; readonly size: number }

export type PreviewTarget = { readonly files: KernelFiles; readonly path: string; readonly kind: "file" | "symlink" | null; readonly readable: boolean; readonly observed?: RowIdentity }

export type FileViewerProps = {
  readonly confirmRow?: boolean
  readonly request?: number
  readonly onTarget?: ((target: PreviewTarget | null) => void) | null
  readonly files: KernelFiles
  /** Absolute. */
  readonly path: string
  readonly detect?: DetectFormat
  /** The line a transcript's reference named, shown at the top of the text. */
  readonly line?: ShownLine | null
  /** The window owns downloading; the card of a file with no preview asks for it. */
  readonly download: (file: DownloadRequest) => void
}

type MediaPreparation = {
  readonly id: number
  readonly format: MediaFormat
  readonly refreshing: boolean
  ready(): void
  failed(error: unknown): void
}
type Presented = OpenedFile & { readonly shownPath: string; readonly firstPage?: TextPage; readonly media?: MediaPreparation }

type Failure = { readonly path: string; readonly reason: "missing" | "kind" | "read"; readonly words: string; readonly bodyFormat?: FileFormat["kind"] | undefined }
type Presentation = { readonly file: Presented; readonly failure?: never } | { readonly failure: Failure; readonly file?: never }

const FileCard = memo(function FileCard({ info, name, type, download, onState }: { readonly info: FileInfo; readonly name: string; readonly type: string; readonly download: FileViewerProps["download"] | null; readonly onState: (state: ViewState) => void }) {
  useReportState(onState, "ready")
  return <PlaceholderView className="files-viewer-card" icon="paperclip" title={name} line="">
    <dl><div><dt>Size</dt><dd>{byteLabel(info.size)}</dd></div><div><dt>Type</dt><dd>{type}</dd></div><div><dt>Modified</dt><dd>{dateLabel(info.modifiedMs)}</dd></div></dl>
    <ActionControl action="files.entry"><ActionButton kind="inverted" data-files-viewer-download disabled={!download} onClick={() => download?.({ path: info.path, name, size: info.size })}>Download</ActionButton></ActionControl>
  </PlaceholderView>
})

const Content = memo(function Content({ files, path, opened, line, download, onState, hidden }: { readonly hidden: boolean; readonly files: KernelFiles; readonly path: string; readonly opened: Presented; readonly line: ShownLine | null; readonly download: FileViewerProps["download"] | null; readonly onState: (state: ViewState) => void }) {
  const format = previewFormat(opened), name = nameOf(path), { info } = opened
  if (opened.media) {
    const { format, refreshing, ready, failed } = opened.media
    return <div hidden={hidden} className="files-media-preview">
      <MediaView files={files} path={path} info={info} format={format} refreshing={refreshing} ready={ready} failed={failed}
        undrawable={<FileCard info={info} name={name} type={typeLabel(format)} download={download} onState={onState} />} />
    </div>
  }
  switch (format.kind) {
    case "text": return <TextView files={files} path={path} info={info} firstPage={opened.firstPage} name={name} language={format.language} line={line} onState={onState} />
    case "markdown": return <MarkdownView files={files} path={path} info={info} firstPage={opened.firstPage} name={name} line={line} onState={onState} />
    case "binary": return <FileCard info={info} name={name} type={format.type} download={download} onState={onState} />
  }
})

/** The words for a file that cannot be opened, as the person reads them: the kernel's reason without its internal codes. */
const reasonOf = (error: unknown): string => messageOf(error).replace(/\s*\((?:code|retryable)=[^)]*\)/g, "").trim()

const OpenedFileView = memo(function OpenedFileView({ files, path, detect, line, download, request, onTarget, confirmRow }: Required<FileViewerProps>) {
  // The data layer remembers what a file is, so a file seen before draws at once; a file never seen is read, and until it is ready
  // the last one that opened stays, so a quick open never blinks.
  const remembered = useResource(filesFileResource, files.kernelId, { path })
  const [presentation, setPresentation] = useState<Presentation | null>(null)
  const [pendingMedia, setPendingMedia] = useState<Presented | null>(null)
  const mediaId = useRef(0)
  const cached = remembered.state === "data" ? remembered.data : null
  useLayoutEffect(() => {
    // Metadata alone can draw a card. Remember the actual card even if its fresh stat is overtaken.
    if (cached && previewFormat(cached).kind === "binary") {
      setPresentation(current => current?.failure?.path === path ? current : { file: { ...cached, shownPath: path } })
    }
  }, [cached, path])
  const displayed = useRef<Presented | null>(null)
  const [downloadPath, setDownloadPath] = useState<string | null>(null)
  const [reported, setReported] = useState<ViewState>("loading")
  const report = useCallback((state: ViewState) => setReported(state), [])

  useEffect(() => {
    let revision = 0
    let opened = false
    let stop = () => {}
    let bodyRead: AbortController | null = null
    const identify = (kind: PreviewTarget["kind"], readable = false, observed?: FileInfo) => {
      onTarget?.({ files, path, kind, readable, ...(observed ? { observed } : {}) })
      setDownloadPath(readable ? path : null)
    }
    const setFailure = (failure: Failure) => setPresentation(current => {
      // A failed metadata refresh may keep this path's drawn preview. A failed new body has its own presentation.
      if (failure.reason === "read" && !failure.bodyFormat && current?.file?.shownPath === path) return current
      return { failure }
    })
    const fail = (error: unknown, bodyFormat?: FileFormat["kind"]) => {
      const refusal = filePathRefusal(error)
      setFailure({ path, reason: refusal ?? "read", words: reasonOf(error), bodyFormat: refusal ? undefined : bodyFormat })
    }
    const open = async (info: FileInfo) => {
      const reading = ++revision
      bodyRead?.abort()
      setPendingMedia(null)
      if (info.kind !== "file" && info.kind !== "symlink") {
        identify(null, false, info)
        setFailure({ path, reason: "kind", words: info.kind === "directory" ? "This path is a folder" : "This item cannot be previewed" })
        return
      }
      onTarget?.(null)
      setDownloadPath(null)
      let bodyFormat: FileFormat["kind"] | undefined
      try {
        const file = await files.open(path, detect, info)
        if (reading !== revision) return
        const previous = displayed.current
        const format = previewFormat(file)
        let next: Presented = { ...file, shownPath: path }
        if (format.kind === "image" || format.kind === "pdf") {
          bodyFormat = format.kind
          const controller = bodyRead = new AbortController()
          // Keep the same mounted browser element from its load event through presentation.
          await new Promise<void>((ready, failed) => {
            controller.signal.addEventListener("abort", () => ready(), { once: true })
            next = { ...next, media: { id: ++mediaId.current, format, refreshing: previous?.shownPath === path && !!previous.media, ready, failed } }
            setPendingMedia(next)
          })
        } else if ((format.kind === "text" || format.kind === "markdown") && (previous?.shownPath !== path || previewFormat(previous).kind !== format.kind)) {
          bodyFormat = format.kind
          bodyRead = new AbortController()
          const firstPage = await files.textPage(path, info.size, 0, pageBytesFor(info.size), bodyRead.signal)
          next = { ...next, firstPage }
        }
        if (reading !== revision) return
        setPresentation({ file: next })
        setPendingMedia(null)
        opened = true
        identify(info.kind, true)
      } catch (error) {
        if (reading !== revision) return
        setPendingMedia(null)
        const refusal = filePathRefusal(error)
        if (info.kind === "symlink") {
          // Reading follows the link. Trash acts on the directory entry, which can still exist.
          let current: FileInfo
          try { current = await files.stat(path) }
          catch (statError) {
            if (reading === revision) { identify(null); fail(statError) }
            return
          }
          if (reading !== revision) return
          if (current.kind !== "symlink" || !info.revision || current.revision !== info.revision) {
            identify(null)
            setFailure({ path, reason: "kind", words: "This symbolic link has changed" })
            return
          }
          identify("symlink")
          const words = refusal === "missing" ? "This symbolic link’s target no longer exists" : reasonOf(error)
          setFailure({ path, reason: "kind", words })
          return
        }
        fail(error, bodyFormat)
        if (refusal) { identify(null); return }
        const current = await files.stat(path).catch(() => null)
        if (reading === revision) identify(sameRow(info, current) ? "file" : null)
      }
    }
    const gone = () => {
      ++revision
      bodyRead?.abort()
      setPendingMedia(null)
      identify(null)
      if (!opened) setFailure({ path, reason: "missing", words: "" })
    }
    const start = async () => {
      const first = revision
      let info: FileInfo | null = null
      try { info = await files.stat(path, { fresh: confirmRow }) }
      catch (error) {
        if (first !== revision) return
        identify(null)
        fail(error)
      }
      if (first !== revision) return
      // The first watch observation can already be newer than the opening stat.
      stop = files.watchFile(path, next => void open(next), gone, info)
      if (info && first === revision) void open(info)
    }
    setDownloadPath(null)
    setPendingMedia(null)
    void start()
    return () => { ++revision; bodyRead?.abort(); stop(); onTarget?.(null) }
  }, [files, path, request, detect, onTarget, confirmRow])

  const failed = presentation?.failure
  const showing = presentation?.file
  displayed.current = showing ?? null
  const candidate = pendingMedia?.shownPath === path ? pendingMedia : null
  const visible = showing ?? candidate
  const format = failed ? failed.bodyFormat : visible && previewFormat(visible).kind
  const visiblePath = failed?.path ?? visible?.shownPath ?? path
  const state: ViewState = visiblePath !== path ? "loading" : failed ? "error" : !showing ? "loading" : showing.media ? "ready" : reported
  const content = (item: Presented, hidden: boolean) => <Content key={item.media?.id ?? item.shownPath} files={files} path={item.shownPath}
    opened={item} hidden={hidden} line={!hidden && item.shownPath === path ? line : null}
    download={!hidden && downloadPath === path && item.shownPath === path ? download : null} onState={report} />
  const openContacts = useContext(OpenContactsContext)
  const isVcardFile = visiblePath.toLowerCase().endsWith(".vcf")
  return <div data-files-viewer aria-label={visiblePath} data-files-format={format} data-files-state={state}>
    {isVcardFile && openContacts && !failed ? (
      <div className="files-vcard-bar" data-files-vcard-bar>
        <span>vCard contacts file</span>
        <ActionButton
          kind="inverted"
          data-action="files-import-vcf"
          onClick={() => openContacts(files.kernelId, visiblePath)}
        >
          Import into Contacts
        </ActionButton>
      </div>
    ) : null}
    {failed?.bodyFormat ? <p className="files-viewer-error" role="alert">{failed.words}</p>
      : failed ? <p className="files-viewer-empty" data-files-viewer-empty>{failed.reason === "missing" ? <>This file no longer exists<small>{failed.path}</small></> : <>{failed.words}<small>{failed.path}</small></>}</p>
      : !visible ? <DelayedLoadingMark key={path} /> : null}
    {showing && content(showing, false)}
    {candidate && content(candidate, !!showing || !!failed)}
  </div>
})

export const FileViewer = memo(function FileViewer({ files, path, detect = detectFormat, line = null, download, request = 0, onTarget = null, confirmRow = false }: FileViewerProps) {
  // The same path on another machine starts over; another path on this machine keeps the file shown until the new one is ready.
  return <OpenedFileView key={files.kernelId} files={files} path={path} detect={detect} line={line} download={download} request={request} onTarget={onTarget} confirmRow={confirmRow} />
})

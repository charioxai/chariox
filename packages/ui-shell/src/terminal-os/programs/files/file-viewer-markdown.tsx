// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Markdown file up to 1 MiB: drawn by the transcript's own Markdown renderer (no HTML is let through), with its source one tab away.
import { OpenArea } from "../../../design-system/OpenArea.js"
import { memo, useEffect, useRef, useState } from "react"
import type { FileInfo, KernelFiles, TextPage } from "@chariox/terminal-domain"

import { ActionControl } from "../../action-control.js"
import { DelayedLoadingMark } from "./delayed-loading-mark.js"
import { PaneMarkdown } from "../../pane-content.js"
import { useFilesEnvCommands } from "../../ui-actions/files-env-commands.js"
import { useReportState, type ViewState } from "./file-viewer-shared.js"
import type { ShownLine } from "./files-state.js"
import { TextPane } from "./file-viewer-text.js"
import { usePagedText } from "./use-paged-text.js"

const modes = [["rendered", "Rendered"], ["source", "Source"]] as const

export const MarkdownView = memo(function MarkdownView({ files, path, info, firstPage, name, line, onState }: { readonly files: KernelFiles; readonly path: string; readonly info: FileInfo; readonly firstPage: TextPage | undefined; readonly name: string; readonly line: ShownLine | null; readonly onState: (state: ViewState) => void }) {
  const paged = usePagedText(files, path, info, firstPage)
  useReportState(onState, paged.state)
  // A line is a place in the source: a reference that names one opens the source tab.
  const [mode, setMode] = useState<(typeof modes)[number][0]>(line ? "source" : "rendered")
  const root = useRef<HTMLDivElement>(null)
  useEffect(() => { if (line) setMode("source") }, [line?.request])
  useFilesEnvCommands(root, "[data-files-window]", envelope => {
    if (envelope.command.kind !== "filesViewer" || !envelope.command.mode) return
    envelope.handled = true
    setMode(envelope.command.mode)
    envelope.detail = { ...(envelope.detail ?? {}), mode: envelope.command.mode }
  })
  return <div ref={root} className="files-viewer-markdown" data-files-markdown-mode={mode}>
    <div className="files-viewer-tabs" role="tablist" aria-label="Markdown view">
      {modes.map(([id, label]) => <ActionControl key={id} action="files.viewer"><OpenArea role="tab" className={`window-tab${mode === id ? " active" : ""}`} aria-selected={mode === id} data-files-markdown-tab={id} onClick={() => setMode(id)}>{label}</OpenArea></ActionControl>)}
    </div>
    {mode === "source" ? <TextPane paged={paged} info={info} name={name} language="markdown" line={line} /> : <>
      {paged.pages[0] ? <div className="files-viewer-rendered"><PaneMarkdown text={paged.pages[0].text} /></div> : paged.error === null ? <DelayedLoadingMark /> : null}
      {paged.error !== null ? <p className="files-viewer-error" role="alert">{paged.error}</p> : null}
    </>}
  </div>
})

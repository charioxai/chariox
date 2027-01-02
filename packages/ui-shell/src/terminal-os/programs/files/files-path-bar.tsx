// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Files window's path bar: the folder as segments the person can go back to, or, after a click on its empty part
// or Ctrl+L, a field in the same place for a typed or pasted path.
import { memo, useLayoutEffect, useRef, useState } from "react"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { TextField } from "../../../design-system/TextField.js"

import { ActionControl } from "../../action-control.js"
import { pathChain, nameOf } from "./files-paths.js"
import type { EntryDrag } from "./use-files-drag.js"

export interface PathBarProps {
  readonly folder: string
  readonly go: (folder: string) => void
  readonly drag: EntryDrag
  readonly typing: boolean
  readonly setTyping: (typing: boolean) => void
  /** Goes to a typed path; the field stays when there is nothing there. */
  readonly goTo: (typed: string) => void
  /** Hands the keys back to the window after Enter or Esc. */
  readonly refocus: () => void
}

/** The bar's text is the absolute path while it shows segments. */
export const FilesPathBar = memo(function FilesPathBar({ folder, go, drag, typing, setTyping, goTo, refocus }: PathBarProps) {
  const chain = pathChain(folder)
  return <nav className="files-path" data-files-path aria-label="Folder" onClick={event => { if (!typing && !(event.target as Element).closest("button")) setTyping(true) }}>
    {typing ? <PathField key={folder} folder={folder} goTo={goTo} cancel={refocusing => { setTyping(false); if (refocusing) refocus() }} />
      : chain.map((path, index) => <span key={path}>{index > 1 ? "/" : null}<ActionControl action="files.navigate"><OpenArea className="files-path-segment" aria-current={index === chain.length - 1 ? "location" : undefined} data-files-drop-target={drag.over === path && index < chain.length - 1 ? "" : undefined} onClick={() => go(path)} {...(index < chain.length - 1 ? drag.target(path) : {})}>{index === 0 ? "/" : nameOf(path)}</OpenArea></ActionControl></span>)}
  </nav>
})

/** The bar's place while the folder is still being asked for, so what is under it does not move when the path comes. */
export const FilesPathPlace = memo(function FilesPathPlace() {
  return <div className="files-path" aria-hidden="true" data-files-path-place><span><span className="files-path-segment">/</span></span></div>
})

const PathField = memo(function PathField({ folder, goTo, cancel }: { readonly folder: string; readonly goTo: (typed: string) => void; readonly cancel: (refocus: boolean) => void }) {
  const [text, setText] = useState(folder)
  const field = useRef<HTMLInputElement>(null)
  useLayoutEffect(() => { field.current?.focus(); field.current?.select() }, [])
  return <TextField ref={field} compact className="files-path-field" aria-label="Go to path" spellCheck={false} autoComplete="off" value={text}
    onChange={event => setText(event.target.value)}
    onKeyDown={event => {
      if (event.nativeEvent.isComposing) return
      if (event.key === "Escape" || event.key === "Enter") { event.preventDefault(); event.stopPropagation() }
      if (event.key === "Escape") cancel(true)
      else if (event.key === "Enter") { const typed = text.trim(); if (typed) goTo(typed); else cancel(true) }
    }}
    // A click elsewhere ends the field; the page losing focus to another app does not, so a path copied there can be pasted on return.
    onBlur={event => { if (event.relatedTarget !== null || event.currentTarget.ownerDocument.hasFocus()) cancel(false) }} />
})

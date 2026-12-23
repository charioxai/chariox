// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useLayoutEffect, useRef, useState } from "react"
import { shapeBounds, type Annotation } from "./shapes.js"

export const ScreenshotTextInput = memo(function ScreenshotTextInput({ shape, canvas, change, commit, cancel }: {
  shape: Annotation; canvas: HTMLCanvasElement; change(text: string): void; commit(): void; cancel(): void
}) {
  const field = useRef<HTMLTextAreaElement>(null), [scale, setScale] = useState(1)
  const box = shapeBounds(shape)
  useLayoutEffect(() => {
    const measure = () => setScale(canvas.getBoundingClientRect().width / canvas.width)
    measure()
    const observer = new ResizeObserver(measure); observer.observe(canvas)
    field.current?.focus({ preventScroll: true })
    field.current?.setSelectionRange(shape.text.length, shape.text.length)
    return () => observer.disconnect()
  }, [canvas, shape.id])
  return <textarea ref={field} className="screenshot-editor-text" aria-label="Annotation text" value={shape.text} maxLength={1024}
    style={{ left: `${box.x / canvas.width * 100}%`, top: `${box.y / canvas.height * 100}%`, width: `${box.width / canvas.width * 100}%`, height: `${box.height / canvas.height * 100}%`, color: shape.color, fontSize: 24 * scale, lineHeight: `${28 * scale}px` }}
    onChange={event => change(event.target.value)} onBlur={commit} onKeyDown={event => {
      event.stopPropagation()
      if (event.nativeEvent.isComposing) return
      if (event.key === "Escape") { event.preventDefault(); cancel() }
      else if (event.key === "Enter" && !event.shiftKey) { event.preventDefault(); commit(); canvas.focus() }
    }} />
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState, type CSSProperties } from "react"
import { createRoot } from "react-dom/client"
import { IconArrowBackUp, IconCheck, IconX } from "@tabler/icons-react"
import { Button, Modal } from "../../design-system/index.js"
import { ScreenshotTextInput } from "./text-input.js"
import { editorPoint, editorRectangle, type Point } from "./raster.js"
import { ScreenshotEditorModel } from "./model.js"
import { EditorHistory } from "./history.js"
import { annotationColors, createAnnotation, createStroke, hitAnnotation, isStroke, moveAnnotation, resizeAnnotation, shapeBounds, type Annotation, type ShapeTool } from "./shapes.js"
import { nextScreenshot, type ScreenshotVersion } from "./version.js"
import { ScreenshotGesturePreview, type EditorPreview } from "./preview.js"
import { ScreenshotEditorToolbar, editorTools, type Tool } from "./toolbar.js"
import { ImageEditingLimitError, imageEditingLimitReason } from "./limits.js"
import { screenshotEditorStyles } from "../../styles/screenshot-editor.js"
type Gesture = { start: Point; shape?: Annotation; resize?: boolean; preview?: Annotation; points?: Point[]; erased?: Set<string> }
const shapeTools = ["arrow", "line", "ellipse", "box", "text", "blur", "redact"]
let editing = false
function Editor({ input, check, apply, finish }: { input: ScreenshotVersion; check(): void; apply(value: ScreenshotVersion): Promise<void>; finish(): void }) {
  const canvas = useRef<HTMLCanvasElement>(null), model = useRef<ScreenshotEditorModel | null>(null), gesture = useRef<Gesture | null>(null)
  // The session edits a fork: Cancel drops it and the attached edit stays as it was.
  const [history] = useState(() => input.history?.fork() ?? new EditorHistory())
  const [opened, setOpened] = useState<object>()
  const [tool, setTool] = useState<Tool>("pen")
  const draft = useRef<Annotation | null>(null), [editingText, setEditingText] = useState<Annotation | null>(null)
  const [ready, setReady] = useState(false), [busy, setBusy] = useState(false)
  const [color, setColor] = useState<string>(annotationColors[0]), [width, setWidth] = useState(4), [selected, setSelected] = useState<string>()
  const [revision, setRevision] = useState(0), [error, setError] = useState<string | null>(null), [preview, setPreview] = useState<EditorPreview | null>(null)
  const [viewOnlyReason, setViewOnlyReason] = useState(() => imageEditingLimitReason(input.file.size, 0, input.file.type))
  const [viewUrl, setViewUrl] = useState<string>(), [actualSize, setActualSize] = useState(false)
  const [viewDimensions, setViewDimensions] = useState<{ width: number; height: number }>()
  const refresh = (id?: string, shapes?: Annotation[]) => { model.current?.render(id, shapes, canvas.current ? canvas.current.width / Math.max(1, canvas.current.getBoundingClientRect().width) : 1); setRevision(value => value + 1) }
  const fail = (e: unknown) => setError(e instanceof Error ? e.message : "Annotation failed")
  const changeDraft = (value: Annotation | null) => { draft.current = value; setEditingText(value) }
  const finishText = (save = true) => {
    const shape = draft.current
    if (!shape) return
    changeDraft(null)
    try {
      check()
      const existing = model.current?.shapes.find(value => value.id === shape.id)
      if (save && shape.text.trim()) {
        if (!existing) model.current!.add(shape)
        else if (existing.text !== shape.text) model.current!.update(shape)
      } else if (save && existing) model.current!.remove(shape.id)
      setSelected(save ? shape.id : undefined); refresh(save ? shape.id : undefined)
    } catch (e) { fail(e) }
  }
  const editText = (shape: Annotation) => {
    changeDraft(shape); setSelected(shape.id)
    refresh(undefined, model.current!.shapes.filter(value => value.id !== shape.id))
  }
  const cancelGesture = () => { gesture.current = null; setPreview(null); refresh(selected) }
  useEffect(() => {
    let active = true
    const editor = imageEditingLimitReason(input.file.size, 0, input.file.type) ? null : new ScreenshotEditorModel(canvas.current!, history); model.current = editor
    if (editor) void editor.load(input.original, check).then(() => { if (active) { setOpened(history.current); setReady(true); setRevision(value => value + 1) } }).catch(e => {
      if (active) { if (e instanceof ImageEditingLimitError) setViewOnlyReason(e.message); else fail(e) }
    })
    let timer: ReturnType<typeof setInterval> | undefined
    const tick = () => { try { check() } catch { history.discardFork(); finish() } }
    const startTimer = () => { if (timer === undefined && !document.hidden) timer = setInterval(tick, 100) }
    const stopTimer = () => { if (timer !== undefined) { clearInterval(timer); timer = undefined } }
    const onVisibility = () => { if (document.hidden) stopTimer(); else { tick(); startTimer() } }
    document.addEventListener("visibilitychange", onVisibility)
    startTimer()
    return () => { active = false; document.removeEventListener("visibilitychange", onVisibility); stopTimer(); editor?.dispose(); model.current = null }
  }, [input, check, finish, history])
  useEffect(() => {
    if (!viewOnlyReason) return
    try { check() } catch { finish(); return }
    const url = URL.createObjectURL(input.file); setViewUrl(url)
    return () => URL.revokeObjectURL(url)
  }, [input, viewOnlyReason, check, finish])
  const point = (event: { clientX: number; clientY: number; currentTarget: HTMLCanvasElement }) => {
    const bounds = event.currentTarget.getBoundingClientRect()
    return editorPoint({ x: event.clientX, y: event.clientY }, { x: bounds.x, y: bounds.y, width: bounds.width, height: bounds.height }, event.currentTarget.width, event.currentTarget.height)
  }
  const cancel = () => { if (busy) return; changeDraft(null); cancelGesture(); history.discardFork(); finish() }
  const done = async () => {
    if (busy) return
    finishText(); setBusy(true); cancelGesture()
    try {
      check()
      const changed = ready && history.loaded && history.current !== opened
      await apply(viewOnlyReason || !ready ? input : changed ? nextScreenshot(input, await model.current!.flatten(check), history) : { ...input, history })
      finish()
    } catch (e) { fail(e); setBusy(false) }
  }
  const choose = (value: Tool) => { finishText(); cancelGesture(); setTool(value); if (value !== "select") { setSelected(undefined); refresh(undefined) } }
  const step = (action: "undo" | "redo" | "revert") => {
    if (!ready || busy) return
    try { check(); cancelGesture(); model.current![action](); setSelected(undefined); setError(null); refresh() } catch (e) { fail(e) }
  }
  const remove = () => { if (selected) { check(); model.current?.remove(selected); setSelected(undefined); refresh(undefined) } }
  const restyle = (style: { color?: string; width?: number }) => {
    if (style.color) setColor(style.color); if (style.width) setWidth(style.width)
    const shape = model.current?.shapes.find(value => value.id === selected)
    if (shape) { check(); model.current!.update({ ...shape, ...style }); refresh(selected) }
  }
  const current = model.current
  const pointShape = (tool: Tool, points: Point[], id: string) => createStroke(id, tool as "pen" | "highlighter", points, { color, width }) ?? undefined
  return <Modal open size="lg" className="screenshot-editor" aria-label="Screenshot editor" onClose={cancel}
    onKeyDown={event => {
      event.stopPropagation()
      if (!event.nativeEvent.isTrusted || busy) return
      const typing = event.target instanceof HTMLElement && !!event.target.closest("input,textarea,[contenteditable=true]")
      const mod = event.ctrlKey || event.metaKey
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); cancel() }
      else if (mod && !event.altKey && !typing && event.key.toLowerCase() === "z") { event.preventDefault(); step(event.shiftKey ? "redo" : "undo") }
      else if (mod && !event.altKey && !typing && event.key.toLowerCase() === "y") { event.preventDefault(); step("redo") }
      else if (ready && !typing && ["Delete", "Backspace"].includes(event.key)) { event.preventDefault(); remove() }
      else if (ready && !typing && !mod && !event.altKey) { const item = editorTools.find(value => value.shortcut.toLowerCase() === event.key.toLowerCase()); if (item) { event.preventDefault(); choose(item.tool) } }
    }}
    footer={<><span>{viewOnlyReason ? (viewDimensions ? `${viewDimensions.width} × ${viewDimensions.height}` : "") : current ? `${current.canvas.width} × ${current.canvas.height}` : ""}</span>
      {viewOnlyReason ? <Button disabled={!viewDimensions} aria-pressed={actualSize} onClick={() => setActualSize(value => !value)}>{actualSize ? "Fit image" : "Actual size"}</Button> : null}
      {viewOnlyReason ? null : <Button disabled={!ready || busy || !history.dirty} title="Restore original capture" onClick={() => step("revert")}><IconArrowBackUp aria-hidden="true" size={18} />Revert</Button>}
      <Button disabled={busy} onClick={cancel}><IconX aria-hidden="true" size={18} />Cancel</Button>
      <Button variant="primary" disabled={busy || (!ready && !viewOnlyReason)} onClick={() => void done()}><IconCheck aria-hidden="true" size={18} />Done</Button></>}>
    <ScreenshotEditorToolbar tool={tool} color={color} width={width} disabled={!ready || busy || !!viewOnlyReason} canUndo={history.canUndo} canRedo={history.canRedo} choose={choose} restyle={restyle} undo={() => step("undo")} redo={() => step("redo")} />
    {error ? <p role="alert">{error}</p> : null}
    {!ready && !viewOnlyReason && !error ? <p role="status">Loading screenshot…</p> : null}
    {viewOnlyReason ? <>
      <p className="screenshot-editor-view-only" role="status">{viewOnlyReason}</p>
      <div className="screenshot-editor-stage" data-view-only data-actual-size={actualSize ? "true" : undefined}>
        {viewUrl ? <img src={viewUrl} alt={input.originalFilename} draggable={false} onError={() => fail(new Error("Image could not be displayed"))} onLoad={event => {
          try { check(); setViewDimensions({ width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight }) } catch { finish() }
        }} /> : null}
      </div>
    </> : <div className="screenshot-editor-stage" data-revision={revision}><div className="screenshot-editor-image" style={ready && current ? { "--shot-w": current.canvas.width, "--shot-h": current.canvas.height } as CSSProperties : undefined}>
      <canvas ref={canvas} role="img" aria-label="Screenshot editing canvas" tabIndex={0} data-tool={tool}
      onPointerDown={event => {
        if (!event.nativeEvent.isTrusted || event.button !== 0 || !ready || busy) return
        try {
          check(); const start = point(event); if (!start) return
          event.currentTarget.focus(); event.currentTarget.setPointerCapture(event.pointerId); event.preventDefault()
          let shape: Annotation | undefined, resize = false
          const tolerance = 10 * event.currentTarget.width / event.currentTarget.getBoundingClientRect().width
          if (tool === "select") {
            const previous = current?.shapes.find(value => value.id === selected)
            if (previous) { const b = shapeBounds(previous); resize = Math.hypot(start.x - b.x - b.width, start.y - b.y - b.height) <= tolerance; if (resize) shape = previous }
            shape ??= current?.shapes.slice().reverse().find(value => hitAnnotation(value, start, tolerance))
            setSelected(shape?.id); if (shape) { setColor(shape.color); setWidth(shape.width) }
            refresh(shape?.id)
          } else setSelected(undefined)
          const erased = new Set<string>()
          if (tool === "eraser") { const hit = current?.shapes.slice().reverse().find(value => hitAnnotation(value, start, tolerance)); if (hit) { erased.add(hit.id); refresh(undefined, current!.shapes.filter(value => !erased.has(value.id))) } }
          gesture.current = { start, shape, resize, points: isStroke({ tool: tool as ShapeTool }) ? [start] : undefined, erased }
        } catch (e) { fail(e) }
      }}
      onPointerMove={event => {
        const drag = gesture.current, end = point(event)
        if (!event.nativeEvent.isTrusted || !drag || !end || busy) return
        try {
          check()
          if (tool === "select" && drag.shape) {
            drag.preview = drag.resize ? resizeAnnotation(drag.shape, end) : moveAnnotation(drag.shape, { x: end.x - drag.start.x, y: end.y - drag.start.y })
            refresh(drag.shape.id, current!.shapes.map(shape => shape.id === drag.shape!.id ? drag.preview! : shape))
            return
          }
          else if (drag.points) { drag.points.push(end); drag.preview = pointShape(tool, drag.points, "preview") }
          else if (tool === "eraser") {
            const hit = current?.shapes.slice().reverse().find(value => !drag.erased!.has(value.id) && hitAnnotation(value, end, 10 * event.currentTarget.width / event.currentTarget.getBoundingClientRect().width))
            if (hit) { drag.erased!.add(hit.id); refresh(undefined, current!.shapes.filter(value => !drag.erased!.has(value.id))) }
            return
          } else if (shapeTools.includes(tool)) drag.preview = createAnnotation("preview", tool as ShapeTool, drag.start, end, { color, width }, "") ?? undefined
          setPreview({ tool, start: drag.start, end, shape: drag.preview })
        } catch (e) { cancelGesture(); fail(e) }
      }}
      onPointerUp={event => {
        const drag = gesture.current; gesture.current = null; setPreview(null)
        if (!event.nativeEvent.isTrusted || !drag || busy) return
        const end = point(event); if (!end) return
        try {
          check()
          if (tool === "select") { if (drag.preview) current!.update(drag.preview); refresh(drag.shape?.id); return }
          if (tool === "eraser") { if (drag.erased!.size) current!.remove(...drag.erased!); refresh(undefined); return }
          if (tool === "text") {
            const existing = current!.shapes.slice().reverse().find(shape => shape.tool === "text" && hitAnnotation(shape, drag.start, 0))
            const shape = existing ?? createAnnotation(crypto.randomUUID(), "text", drag.start, end, { color, width }, "")
            if (shape) editText(shape)
            return
          }
          if (drag.points) {
            const shape = pointShape(tool, [...drag.points, end], crypto.randomUUID())
            if (shape) { current!.add(shape); refresh(undefined) }
          } else if (shapeTools.includes(tool)) {
            const shape = createAnnotation(crypto.randomUUID(), tool as ShapeTool, drag.start, end, { color, width }, "")
            if (shape) { current!.add(shape); setSelected(shape.id); refresh(shape.id) }
          } else if (tool === "crop" && editorRectangle(drag.start, end, event.currentTarget.width, event.currentTarget.height)) { current!.crop(drag.start, end); setSelected(undefined); refresh(undefined) }
        } catch (e) { fail(e) }
      }}
      onPointerCancel={cancelGesture} onDoubleClick={event => {
        if (tool !== "select" || busy || !ready) return
        const start = point(event), shape = start && current!.shapes.slice().reverse().find(shape => shape.tool === "text" && hitAnnotation(shape, start, 0))
        if (shape) editText(shape)
      }} />
      <ScreenshotGesturePreview preview={preview} width={canvas.current?.width ?? 1} height={canvas.current?.height ?? 1} />
      {editingText && canvas.current ? <ScreenshotTextInput shape={editingText} canvas={canvas.current}
        change={text => changeDraft({ ...editingText, text })} commit={() => finishText()} cancel={() => finishText(false)} /> : null}
    </div></div>}
  </Modal>
}
/** Opens the editor from the chip; `apply` runs once, on Done. Cancel resolves without calling it. */
export async function openScreenshotEditor(input: ScreenshotVersion, check: () => void, apply: (value: ScreenshotVersion) => Promise<void>): Promise<void> {
  check()
  if (editing) throw new Error("Close the open screenshot editor first")
  editing = true
  if (!document.head.querySelector("style[data-screenshot-editor-styles]")) {
    const sheet = document.createElement("style"); sheet.dataset.screenshotEditorStyles = "true"; sheet.textContent = screenshotEditorStyles; document.head.append(sheet)
  }
  const trigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
  const host = document.querySelector("[data-terminal-os]") ?? document.querySelector(".terminal-os") ?? document.body
  const element = document.createElement("div"); element.dataset.screenshotEditorRoot = "true"; element.dataset.screenshotOverlay = "true"; host.append(element)
  const root = createRoot(element)
  return new Promise(resolve => {
    let done = false
    const finish = () => {
      if (done) return
      done = true
      queueMicrotask(() => { root.unmount(); element.remove(); editing = false; if (trigger?.isConnected) trigger.focus(); resolve() })
    }
    root.render(<Editor input={input} check={check} apply={apply} finish={finish} />)
  })
}

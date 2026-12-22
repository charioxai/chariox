// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useContext, useEffect, useState } from "react"
import { reportUiError } from "./ui-error.js"
import { Overlay } from "./overlay.js"
import { PaneMentionContext } from "./pane-references.js"
import { Icon } from "./icon.js"
import { useCompact } from "./use-compact.js"

type Picture = { readonly src: string; readonly caption: string }

/** The caption is the image's name for the preview and screen readers; `showCaption` also draws it under the picture. */
/** `src` undefined: the picture is still on its way; its thumbnail holds the place and is the element the picture then fills. */
export const PaneImage = memo(function PaneImage({ src, caption, drawn = false, showCaption = true }: Omit<Picture, "src"> & { readonly src: string | undefined; readonly drawn?: boolean; readonly showCaption?: boolean }) {
  const compact = useCompact()
  const [preview, setPreview] = useState<{ readonly pictures: readonly Picture[]; readonly index: number } | null>(null)
  const [actual, setActual] = useState(false)
  const [failed, setFailed] = useState(false)
  const close = () => { setPreview(null); setActual(false) }
  if (failed) return <ImageUnavailable caption={caption} />
  const move = (delta: number) => setPreview(current => current ? { ...current, index: (current.index + delta + current.pictures.length) % current.pictures.length } : null)
  const picture = preview?.pictures[preview.index]
  return <>
    <span className={drawn ? "ap-figure drawn" : "ap-figure"}>
      <button type="button" className={src ? "ap-thumbnail" : "ap-thumbnail ap-image-loading"} disabled={!src} aria-busy={!src} data-pane-image={src} data-image-caption={caption} aria-label={src ? `Preview ${caption || "image"}` : `Loading ${caption}`} onClick={event => {
        event.preventDefault(); event.stopPropagation()
        if (!src) return
        const buttons = [...(event.currentTarget.closest("[data-turn-id]")?.querySelectorAll<HTMLButtonElement>("[data-pane-image]") ?? [event.currentTarget])]
        const pictures = buttons.map(button => ({ src: button.dataset.paneImage!, caption: button.dataset.imageCaption ?? "Image" }))
        setPreview({ pictures, index: buttons.indexOf(event.currentTarget) })
        setActual(true)
      }} onKeyDown={event => {
        // A Space typed outside a text field goes to the Prompt bar, so this button takes its own.
        if (event.key === " ") { event.preventDefault(); event.currentTarget.click() }
      }}>
        {src ? <img src={src} alt={caption} loading="lazy" decoding="async" onError={() => { reportUiError("pane-image", src); setFailed(true) }} /> : null}
      </button>
      {showCaption && src ? <span className="ap-image-caption">{caption}</span> : null}
    </span>
    {picture ? <Overlay label="Image preview" className="app-popup ap-image-preview" layer="app-popup-layer" deferFocus={compact ? "after-transition" : false} onClose={close}>
      <div onKeyDown={event => { if (event.key === "ArrowLeft" || event.key === "ArrowRight") { event.preventDefault(); move(event.key === "ArrowLeft" ? -1 : 1) } }}>
        <div className="ap-preview-actions">
          {preview!.pictures.length > 1 ? <><button type="button" className="window-action" aria-label="Previous image" onClick={() => move(-1)}><span style={{ display: "inline-flex", transform: "rotate(180deg)" }}><Icon name="chevron" /></span></button><span>{preview!.index + 1} / {preview!.pictures.length}</span><button type="button" className="window-action" aria-label="Next image" onClick={() => move(1)}><Icon name="chevron" /></button></> : null}
          <button type="button" className="button-secondary button-compact" aria-pressed={actual} onClick={() => setActual(value => !value)}>{actual ? "Fit to window" : "100%"}</button>
        </div>
        <div className={`ap-preview-body${actual ? " actual" : ""}`}><img key={picture.src} src={picture.src} alt={picture.caption} /></div>
      </div>
    </Overlay> : null}
  </>
})

// The kernel reads the file from the agent's worktree; the page never fetches a path itself.
// A file the agent is still writing is read again after each of these waits, then given up on.
export const imageReadRetryMs = [1000, 2000, 4000, 8000] as const

/**
 * `optional`: the reply only named the file, so an unreadable one shows nothing rather than a failure.
 * `alternatives`: other forms the reply named the same file by (its full path), read in turn when `path` cannot be.
 */
export const WorkspaceImage = memo(function WorkspaceImage({ path, alternatives = [], caption, optional = false, showCaption = true }: { readonly path: string; readonly alternatives?: readonly string[]; readonly caption: string; readonly optional?: boolean; readonly showCaption?: boolean }) {
  const readImage = useContext(PaneMentionContext)?.readImage
  const [image, setImage] = useState<{ readonly src?: string; readonly failed?: true }>({})
  const forms = [path, ...alternatives].join("\n")
  useEffect(() => {
    if (!readImage) { setImage({ failed: true }); return }
    let live = true, src: string | undefined, retry: ReturnType<typeof setTimeout> | undefined
    setImage({})
    const read = ([first, ...rest]: readonly string[]): ReturnType<typeof readImage> => readImage(first!).catch(error => rest.length ? read(rest) : Promise.reject(error))
    const attempt = (tries: number) => read(forms.split("\n")).then(({ mime, bytes }) => {
      if (!live) return
      src = URL.createObjectURL(new Blob([bytes], { type: mime }))
      setImage({ src })
    }, error => {
      if (!live) return
      const wait = imageReadRetryMs[tries]
      if (wait !== undefined) { retry = setTimeout(() => attempt(tries + 1), wait); return }
      // A file the reply only named may not be a picture at all; only a picture the reply drew is a failure.
      if (!optional) reportUiError("workspace-image", error)
      setImage({ failed: true })
    })
    attempt(0)
    return () => { live = false; clearTimeout(retry); if (src) URL.revokeObjectURL(src) }
  }, [readImage, forms, optional])
  if (image.failed) return optional ? null : <ImageUnavailable caption={caption} />
  // A picture the reply only named shows nothing until it is read; one it drew keeps its place while loading.
  if (optional && !image.src) return null
  return <PaneImage src={image.src} caption={caption} showCaption={showCaption} />
})

/** An image or page that cannot be shown says so where it would have been; why goes to the log, never on screen. */
export const ImageUnavailable = memo(function ImageUnavailable({ caption, kind = "Image", state = "unavailable" }: { readonly caption: string; readonly kind?: "Image" | "Visual"; readonly state?: "unavailable" | "too large" }) {
  return <span className="ap-image-unavailable" role="img" aria-label={`${kind} ${state}: ${caption}`}>
    <Icon name="eye-closed" />
    <span><b>{kind} {state}</b> · {caption}</span>
  </span>
})

/** An ```svg block or a Mermaid diagram in a reply: drawn through an <img>, where an SVG cannot run scripts or load anything. */
export const SvgFigure = memo(function SvgFigure({ source, caption, showCaption = true }: { readonly source: string; readonly caption: string; readonly showCaption?: boolean }) {
  const [src, setSrc] = useState<string | null>(null)
  useEffect(() => {
    const url = URL.createObjectURL(new Blob([source], { type: "image/svg+xml" }))
    setSrc(url)
    return () => URL.revokeObjectURL(url)
  }, [source])
  return src ? <PaneImage src={src} caption={caption} showCaption={showCaption} drawn /> : null
})

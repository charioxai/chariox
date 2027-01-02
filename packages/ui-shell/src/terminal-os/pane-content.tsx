// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Checkbox } from "../design-system/Checkbox.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ShellLink, KioskLinkContext } from "./shell-link.js"
import { createContext, createElement, Fragment, memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from "react"
import { closingMarkup } from "../markdown/markdown-math.js"
import { cachedMath, mathKey, requestMath } from "../markdown/math-render.js"
import { findStableMarkdownSplit, hasMarkdownRefDef, settleStreamingMarkdown } from "./streaming-markdown.js"
import type { Env, MarkdownIt, Token } from "markdown-it"
import { useMarkdownLibrary } from "./markdown-library-chunk.js"
import { PaneClipboardContext } from "./pane-clipboard.js"
import { FileReference, isSafeLinkHref, PaneAppLinkContext, PaneMentionContext, ReferenceText } from "./pane-references.js"
export { PaneAppLinkContext, PaneMentionContext } from "./pane-references.js"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { Icon } from "./icon.js"
import { disclose } from "./use-pane-scroll.js"
import { ImageUnavailable, PaneImage, SvgFigure, WorkspaceImage } from "./pane-images.js"
import { MermaidFigure } from "./mermaid-figure.js"
import { fenceVisualizeLines, HtmlVisual, unavailableVisual, visualFenceTarget, withoutDirectiveMarks } from "./pane-visual.js"

type MarkdownBlockProps = { readonly markdown: MarkdownIt; readonly source: string; readonly references: string; readonly imagesKey: string; readonly shownImages: ReadonlySet<string>; readonly tokens: readonly Token[]; readonly lines: readonly string[] }

const EMPTY_IMAGES: ReadonlySet<string> = new Set()

/** Parse the whole reply once so references, lists and quotes span blank lines; each top-level block is its own memoized component. */
function markdownBlocks(markdown: MarkdownIt, text: string): readonly MarkdownBlockProps[] {
  const env: Env = {}
  const tokens = markdown.parse(text, env)
  const lines = text.split("\n")
  const references = env.references ? JSON.stringify(env.references) : "{}"
  let shownImages: Set<string> | null = null
  for (const token of tokens) {
    const children = token.children
    if (!children) continue
    for (const child of children) {
      if (child.type !== "image") continue
      shownImages ??= new Set()
      shownImages.add(markdown.normalizeLinkText(String(child.attrGet("src") ?? "")))
    }
  }
  const imagesSet: ReadonlySet<string> = shownImages ?? EMPTY_IMAGES
  const imagesKey = shownImages ? [...shownImages].join("\0") : ""
  const blocks: MarkdownBlockProps[] = []
  let start = 0, depth = 0
  tokens.forEach((token, index) => {
    depth += token.nesting
    if (depth) return
    const [from, to] = tokens[start]!.map ?? [0, 0]
    blocks.push({ markdown, source: lines.slice(from, to).join("\n"), references, imagesKey, shownImages: imagesSet, tokens: tokens.slice(start, index + 1), lines })
    start = index + 1
  })
  return blocks
}

/** True inside a turn that is still running: its replies are still streaming. */
export const PaneStreamingContext = createContext(false)

export const PaneMarkdown = memo(function PaneMarkdown({ text }: { readonly text: string }) {
  const library = useMarkdownLibrary()
  return typeof library === "string" ? <MarkdownSource text={text} loading={library === "loading"} /> : <ParsedMarkdown markdown={library.paneMarkdown} text={text} />
})

// The reply's paragraphs as text while the markdown library loads: a cached view of the pane stays over it until then.
const MarkdownSource = memo(function MarkdownSource({ text, loading }: { readonly text: string; readonly loading: boolean }) {
  return <div className="ap-md" data-markdown-pending={loading ? "" : undefined}>{text.split(/\n{2,}/).map((paragraph, index) => <p key={index}>{paragraph}</p>)}</div>
})

function prepareMarkdownText(text: string, streaming: boolean): string {
  return fenceVisualizeLines(fenceRawSvg(withoutDirectiveMarks(streaming ? settleStreamingMarkdown(text) : text), streaming), streaming)
}

interface StreamingMarkdownCache {
  readonly markdown: MarkdownIt
  readonly prefix: string
  readonly prefixBlocks: readonly MarkdownBlockProps[]
  readonly prefixImages: ReadonlySet<string>
  readonly hasRef: boolean
}

function mergeImageSets(a: ReadonlySet<string>, b: ReadonlySet<string>): { readonly set: ReadonlySet<string>; readonly key: string } {
  if (b.size === 0) return { set: a, key: a.size > 0 ? [...a].join("\0") : "" }
  if (a.size === 0) return { set: b, key: [...b].join("\0") }
  const merged = new Set(a)
  for (const item of b) merged.add(item)
  return { set: merged, key: [...merged].join("\0") }
}

/** Pure full-document markdown block parser (used directly by non-streaming renders and streaming equivalence checks). */
export function parseMarkdownBlocksFull(markdown: MarkdownIt, text: string, streaming: boolean): readonly MarkdownBlockProps[] {
  return markdownBlocks(markdown, prepareMarkdownText(text, streaming))
}

export function renderMarkdownBlocksView(blocks: readonly MarkdownBlockProps[], streaming: boolean): ReactNode {
  // A stopped answer's mark follows its last line of text; one that ends in code, a table or a quote takes it on a line of its own.
  const endsInText = ["paragraph_open", "heading_open", "bullet_list_open", "ordered_list_open"].includes(blocks.at(-1)?.tokens[0]?.type ?? "paragraph_open")
  return <div className={`ap-md${endsInText ? "" : " ap-ends-block"}`}>{blocks.map((block, index) => <MarkdownBlock key={index} streaming={streaming} writing={streaming && index === blocks.length - 1} {...block} />)}</div>
}

const ParsedMarkdown = memo(function ParsedMarkdown({ markdown, text }: { readonly markdown: MarkdownIt; readonly text: string }) {
  const streaming = useContext(PaneStreamingContext)
  const streamCacheRef = useRef<StreamingMarkdownCache | null>(null)
  const blocks = useMemo(() => {
    if (!streaming) {
      streamCacheRef.current = null
      return markdownBlocks(markdown, prepareMarkdownText(text, false))
    }
    const prev = streamCacheRef.current
    // Incremental streaming parse (row 2476): keep already-closed blocks parsed and only re-parse the active tail
    // unless a Markdown link reference definition (`[id]: url`) appears, which could resolve references in earlier blocks.
    if (prev && prev.markdown === markdown && !prev.hasRef && text.startsWith(prev.prefix)) {
      const delta = text.slice(prev.prefix.length)
      if (!hasMarkdownRefDef(delta)) {
        const splitInDelta = findStableMarkdownSplit(delta)
        let nextPrefix = prev.prefix
        let nextPrefixBlocks = prev.prefixBlocks
        let nextPrefixImages = prev.prefixImages
        let tailText = delta
        if (splitInDelta > 0) {
          const newlyClosed = delta.slice(0, splitInDelta)
          const added = markdownBlocks(markdown, prepareMarkdownText(newlyClosed, false))
          const addedImages = added[0]?.shownImages ?? EMPTY_IMAGES
          nextPrefix = prev.prefix + newlyClosed
          if (addedImages.size > 0 && nextPrefixImages.size > 0) {
            const merged = mergeImageSets(nextPrefixImages, addedImages)
            nextPrefixImages = merged.set
            nextPrefixBlocks = [...prev.prefixBlocks, ...added].map(b => ({ ...b, shownImages: merged.set, imagesKey: merged.key }))
          } else if (addedImages.size > 0) {
            nextPrefixImages = addedImages
            const key = [...addedImages].join("\0")
            nextPrefixBlocks = [...prev.prefixBlocks.map(b => ({ ...b, shownImages: addedImages, imagesKey: key })), ...added]
          } else if (nextPrefixImages.size > 0) {
            const key = [...nextPrefixImages].join("\0")
            nextPrefixBlocks = [...prev.prefixBlocks, ...added.map(b => ({ ...b, shownImages: nextPrefixImages, imagesKey: key }))]
          } else {
            nextPrefixBlocks = [...prev.prefixBlocks, ...added]
          }
          tailText = delta.slice(splitInDelta)
        }
        streamCacheRef.current = { markdown, prefix: nextPrefix, prefixBlocks: nextPrefixBlocks, prefixImages: nextPrefixImages, hasRef: false }
        const tailBlocks = tailText ? markdownBlocks(markdown, prepareMarkdownText(tailText, true)) : []
        const tailImages = tailBlocks[0]?.shownImages ?? EMPTY_IMAGES
        if (nextPrefixBlocks.length === 0) return tailBlocks
        if (tailImages.size === 0 && nextPrefixImages.size === 0) return [...nextPrefixBlocks, ...tailBlocks]
        const merged = mergeImageSets(nextPrefixImages, tailImages)
        if (tailImages.size === 0) {
          return [...nextPrefixBlocks, ...tailBlocks.map(b => ({ ...b, shownImages: merged.set, imagesKey: merged.key }))]
        }
        return [...nextPrefixBlocks, ...tailBlocks].map(b => ({ ...b, shownImages: merged.set, imagesKey: merged.key }))
      }
    }
    const hasRef = hasMarkdownRefDef(text)
    if (!hasRef) {
      const splitAt = findStableMarkdownSplit(text)
      if (splitAt > 0) {
        const prefix = text.slice(0, splitAt)
        const tail = text.slice(splitAt)
        const prefixBlocks = markdownBlocks(markdown, prepareMarkdownText(prefix, false))
        const prefixImages = prefixBlocks[0]?.shownImages ?? EMPTY_IMAGES
        streamCacheRef.current = { markdown, prefix, prefixBlocks, prefixImages, hasRef: false }
        const tailBlocks = tail ? markdownBlocks(markdown, prepareMarkdownText(tail, true)) : []
        const tailImages = tailBlocks[0]?.shownImages ?? EMPTY_IMAGES
        if (tailImages.size === 0 && prefixImages.size === 0) return [...prefixBlocks, ...tailBlocks]
        const merged = mergeImageSets(prefixImages, tailImages)
        return [...prefixBlocks, ...tailBlocks].map(b => ({ ...b, shownImages: merged.set, imagesKey: merged.key }))
      }
    }
    streamCacheRef.current = { markdown, prefix: "", prefixBlocks: [], prefixImages: EMPTY_IMAGES, hasRef }
    return markdownBlocks(markdown, prepareMarkdownText(text, true))
  }, [markdown, text, streaming])
  return renderMarkdownBlocksView(blocks, streaming)
})

// An agent asked for an inline chart often writes the <svg> element itself rather than a ```svg fence; one starting a line
// outside any fence is drawn as that fence would be. While the reply streams, an element not yet closed is an open fence,
// so it waits as a drawing to come rather than showing its source.
export function fenceRawSvg(text: string, streaming = false): string {
  if (!text.includes("<svg")) return text
  let fenced = false
  const out: string[] = [], lines = text.split("\n")
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index]!
    if (/^\s{0,3}(```|~~~)/.test(line)) fenced = !fenced
    const start = !fenced && /^\s{0,3}<svg[\s>]/.test(line)
    const end = start ? lines.findIndex((candidate, at) => at >= index && /<\/svg>\s*$/.test(candidate)) : -1
    if (start && end < 0 && streaming) { out.push("```svg", ...lines.slice(index)); break }
    if (end < 0) { out.push(line); continue }
    out.push("```svg", ...lines.slice(index, end + 1), "```")
    index = end
  }
  return out.join("\n")
}

// A block renders from its own source lines and the reply's link definitions, so streaming re-renders only the block that changed.
// `writing`: the block the reply is still adding to, whose paragraph may yet name more files.
const MarkdownBlock = memo(function MarkdownBlock({ markdown, tokens, lines, shownImages, streaming, writing }: MarkdownBlockProps & { readonly streaming: boolean; readonly writing: boolean }) {
  return <>{renderTokens(markdown, tokens, lines, shownImages, streaming, writing)}</>
}, (previous, next) => previous.source === next.source && previous.references === next.references && previous.imagesKey === next.imagesKey && previous.streaming === next.streaming && previous.writing === next.writing)

// A fence still streaming runs to the end of the reply without its closing marker; it is highlighted once closed.
function fenceClosed(token: Token, lines: readonly string[]): boolean {
  const [from, to] = token.map ?? [0, 0]
  return to - from > 1 && new RegExp(`^\\s*${token.markup[0]}{${token.markup.length},}\\s*$`).test(lines[to - 1] ?? "")
}

const safeImage = (src: string) => /^(?:https?:\/\/|blob:|data:image\/(?:png|jpe?g|gif|webp|svg\+xml)[;,])/i.test(src)
// A reference without a scheme names a file in the reply's agent workspace.
const workspacePath = (reference: string) => Boolean(reference) && !/^(?:[a-z][a-z0-9+.-]*:|#|\/\/)/i.test(reference)

// An agent that saves a picture often names the file instead of embedding it. A paragraph whose only file is one picture
// ("I saved the chart as cost.svg", "chart.svg, drawn from costs.csv") shows it under the paragraph; a paragraph naming
// several pictures, three files or more, or files by a pattern ("chart-*.svg") is a listing and shows none.
// Anchor the start of a glob token so long unbroken words never trigger O(n^2) regex backtracking (Row 2764).
const filePattern = /(?<![\w.*-])[\w.-]*\*[\w.*-]*\.[A-Za-z]\w{0,5}\b/
const fileName = /(?:^|[\s(`'"])((?:\/|\.\/)?[\w@%+~-][\w@%+~.-]+(?:\/[\w@%+~.-]+)*(?:\.[A-Za-z][A-Za-z0-9]{0,5}|\/))(?=$|[\s).,;:!?`'"])/g
const picture = /\.(?:png|jpe?g|gif|webp|svg)$/i
function namedPicture(markdown: MarkdownIt, inline: Token): readonly string[] | null {
  let link = 0
  const files = (inline.children ?? []).flatMap(child => {
    if (child.type === "link_close") link--
    if (child.type === "link_open") {
      link++
      // A link to a file in the workspace names it; a web address is not a file the agent wrote.
      const href = String(child.attrGet("href") ?? "")
      return workspacePath(href) && /\.\w+$/.test(href) ? [markdown.normalizeLinkText(href)] : []
    }
    return !link && (child.type === "code_inline" || child.type === "text") ? [...` ${child.content} `.matchAll(fileName)].map(match => match[1]!) : []
  })
  if (files.length === 0) return null
  if (inline.content.includes("*") && filePattern.test(inline.content)) return null
  // A file named twice (its name, then its full path) is one file: it is read as named first, and as named after when that cannot be read.
  const named = new Map<string, string[]>()
  for (const file of files) { const name = file.split("/").filter(Boolean).at(-1) ?? file; const forms = named.get(name) ?? []; if (!forms.includes(file)) forms.push(file); named.set(name, forms) }
  const unique = [...named.values()], pictures = unique.filter(forms => picture.test(forms[0]!))
  return pictures.length === 1 && unique.length <= 2 ? pictures[0]! : null
}

/** Renders a safe transcript link, upgrading matched `chariox-app://` or manifest external HTTPS URLs into an App chip. */
const PaneLink = memo(function PaneLink({ href, label, children }: { readonly href: string; readonly label: string; readonly children: ReactNode }) {
  const room = useContext(PaneMentionContext)
  const appLinks = useContext(PaneAppLinkContext)
  const scope = room?.kernelId || room?.roomId ? { kernelId: room.kernelId ?? null, roomId: room.roomId ?? null } : undefined
  const kiosk = useContext(KioskLinkContext)
  const chip = appLinks?.renderLink(href, label, scope)
  if (chip) return chip
  const host = kiosk ? null : linkHost(href, label)
  const link = <ShellLink href={href} title={href} target="_blank" rel="noreferrer noopener">{children}</ShellLink>
  return host ? <>{link}<span className="ap-link-host"> · {host}</span></> : link
})

/** The site a web link leads to, when its words do not already say it: "Git" leads to git-scm.com. */
export function linkHost(href: string, label: string): string | null {
  let url: URL
  try { url = new URL(href) } catch { return null }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null
  const host = url.hostname.replace(/^www\./, "")
  const bare = (text: string) => text.trim().toLowerCase().replace(/^https?:\/\//, "").replace(/^www\./, "").replace(/\/$/, "")
  return bare(label).includes(host.toLowerCase()) ? null : host
}

/** Whether a picture the reply names is one it already shows: the same path, or one ending in the other ("square.png" and "/work/square.png"). */
const samePicture = (shown: string, named: string) => {
  const [a, b] = [shown, named].map(path => path.replace(/^\.\//, ""))
  return a === b || a.endsWith(`/${b}`) || b.endsWith(`/${a}`)
}

const tempPath = /^\/(?:tmp|var\/tmp|private\/tmp|var\/folders|private\/var\/folders)\//

function renderTokens(markdown: MarkdownIt, tokens: readonly Token[], lines: readonly string[], shown: ReadonlySet<string> = new Set(), streaming = false, writing = false): ReactNode[] {
  // An element is keyed by its opening token, which keeps its place while a streaming reply grows inside it.
  const root: ReactNode[] = [], stack: { token: Token; at: number; children: ReactNode[] }[] = []
  const add = (node: ReactNode) => (stack.at(-1)?.children ?? root).push(node)
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index]!
    if (token.nesting === 1) { stack.push({ token, at: index, children: [] }); continue }
    if (token.nesting === -1) {
      const frame = stack.pop()
      if (!frame) continue
      const open = frame.token, key = frame.at
      if (open.tag === "a") {
        const href = String(open.attrGet("href") ?? "")
        const label = plainText(frame.children)
        if (workspacePath(href)) {
          add(<FileReference key={key} path={href}>{frame.children}</FileReference>)
        } else if (!isSafeLinkHref(href)) {
          add(<span key={key}>{frame.children}</span>)
        } else {
          add(<PaneLink key={key} href={href} label={label}>{frame.children}</PaneLink>)
        }
      } else if (open.tag === "table") add(<PaneTable key={key}>{frame.children}</PaneTable>)
      else if (open.tag === "p") {
        add(createElement("p", { key }, frame.children))
        // A path the agent merely mentions stays quiet when it is not readable, unless it is in a temp directory, where agents save pictures for the reader.
        // A paragraph still being written may yet name more files, which would take its picture away again.
        const forms = writing ? null : namedPicture(markdown, tokens[index - 1]!)
        const [path, ...alternatives] = forms ?? []
        if (path && !forms!.some(form => [...shown].some(image => samePicture(image, form)))) add(<WorkspaceImage key={`${key}:${path}`} path={path} alternatives={alternatives} caption={path.split("/").at(-1)!} optional={!forms!.some(form => tempPath.test(form))} />)
      }
      else add(createElement(open.tag, { key, ...(open.tag === "ol" && open.attrGet("start") ? { start: Number(open.attrGet("start")) } : {}), ...(open.meta?.task ? { className: "ap-task-item" } : {}), ...cellAlignment(open) }, frame.children))
      continue
    }
    // A GFM task item ("- [x] done") is a list item led by a read-only checkbox, not a bullet and the literal brackets.
    const task = tokens[index - 2]?.type === "list_item_open" && token.children?.[0]?.type === "text" ? /^\[([ xX])\]\s+/.exec(token.children[0].content) : null
    if (task) {
      tokens[index - 2]!.meta = { ...tokens[index - 2]!.meta, task: true }
      const [first, ...rest] = token.children!
      add(<span key={index}><Checkbox className="ap-task" aria-label={task[1] !== " " ? "Done" : "Not done"} checked={task[1] !== " "} disabled readOnly />{renderTokens(markdown, [{ ...first!, content: first!.content.slice(task[0].length) } as Token, ...rest], lines, shown)}</span>)
    } else if (token.type === "inline") add(<span key={index}>{renderTokens(markdown, token.children ?? [], lines, shown)}</span>)
    else if (token.type === "text") add(stack.some(frame => frame.token.tag === "a") ? token.content : <ReferenceText key={index} text={token.content} />)
    else if (token.type === "code_inline") add(<code key={index} className="inline"><ReferenceText text={token.content} /></code>)
    else if (token.type === "math_inline" || token.type === "math_block") add(<PaneMath key={index} tex={token.content} markup={token.markup} display={token.meta?.display === true} block={token.type === "math_block"} />)
    else if (token.type === "fence" || token.type === "code_block") {
      const [language = "", ...name] = token.info.trim().split(/\s+/)
      if (token.type === "fence" && language === "chariox-visual") {
        if (name[0] === unavailableVisual) { add(<ImageUnavailable key={index} caption="visual" kind="Visual" />); continue }
        // A fence that names no page is the agent's own code block.
        const closed = fenceClosed(token, lines)
        const target = closed ? visualFenceTarget(token.content) : null
        if (target) { add(<HtmlVisual key={index} path={target.path} caption={target.path.split("/").at(-1) || "Visual"} wide={target.wide} />); continue }
        if (!closed) { add(<div key={index} className="ap-skeleton" role="status" aria-label="Drawing"><i /><b /><b /></div>); continue }
      }
      if (token.type === "fence" && language.toLowerCase() === "svg" && fenceClosed(token, lines)) { add(<SvgFigure key={index} source={token.content} caption={name.join(" ") || "Diagram"} showCaption={name.length > 0} />); continue }
      // A drawing still streaming is not shown as its source; the loading placeholder holds its place until it is complete.
      if (token.type === "fence" && language.toLowerCase() === "svg" && streaming) { add(<div key={index} className="ap-skeleton" role="status" aria-label="Drawing"><i /><b /><b /></div>); continue }
      const closed = token.type === "code_block" || fenceClosed(token, lines)
      const code = <PaneCode key={index} text={token.content.replace(/\n$/, "")} language={language} filename={name.join(" ")} highlight={closed} streaming={!closed} />
      add(token.type === "fence" && language.toLowerCase() === "mermaid" && fenceClosed(token, lines) ? <MermaidFigure key={index} source={token.content} caption={name.join(" ") || "Diagram"} showCaption={name.length > 0} code={code} /> : code)
    } else if (token.type === "image") {
      const src = String(token.attrGet("src") ?? "")
      const caption = token.content || "Image"
      // Its alt text names it for the preview and screen readers; under the picture it repeats the title the chart already has.
      // A picture of an HTML page the agent wrote is that page.
      if (workspacePath(src) && /\.html?$/i.test(src)) { add(<HtmlVisual key={index} path={markdown.normalizeLinkText(src)} caption={caption} />); continue }
      add(safeImage(src) ? <PaneImage key={index} src={src} caption={caption} showCaption={false} /> : workspacePath(src) ? <WorkspaceImage key={index} path={markdown.normalizeLinkText(src)} caption={caption} showCaption={false} /> : <span key={index}>{caption}</span>)
    } else if (token.type === "softbreak" || token.type === "hardbreak") add(<br key={index} />)
    else if (token.type === "hr") add(<hr key={index} />)
    else if (token.content) add(token.content)
  }
  return root
}

// A GFM column's alignment (`---:`, `:---:`) is the only style a reply may set, on its header and cells.
const cellAlignment = (open: Token) => {
  const align = (open.tag === "th" || open.tag === "td") && /^text-align:(left|right|center)$/.exec(String(open.attrGet("style") ?? ""))?.[1]
  return align ? { style: { textAlign: align } } : {}
}

// The native table semantics remain at every width; labels make each row readable as a card in a tile.
// A column is at least 6em wide (see pane-styles) and widens with its longest cell, a long one counting at most a wrapped share;
// a row of them fits the wide frame (the pane's width, up to 1100px) while it stays within this many em.
const MIN_COLUMN_EM = 6
const CHARACTER_EM = 0.55
const WRAPPED_CELL_CHARS = 24
const CELL_PADDING_EM = 0.8
const TABLE_BUDGET_EM = 64

const PaneTable = memo(function PaneTable({ children }: { readonly children: ReactNode[] }) {
  const headers: string[] = []
  const cellChars: number[] = []
  // Which sides have columns scrolled out of the box; the frame fades the edge they are behind, so a cut column reads as more to scroll to.
  const box = useRef<HTMLDivElement>(null)
  const [more, setMore] = useState<"" | "left" | "right" | "both">("")
  useLayoutEffect(() => {
    const element = box.current, view = element?.ownerDocument.defaultView
    if (!element || !view) return
    const measure = () => {
      // Hidden retained phone windows have no visible scroll box; skip layout reads and state churn until revealed.
      if (element.ownerDocument.hidden || element.closest("[hidden]") || (element.clientWidth === 0 && element.scrollWidth === 0)) return
      const left = element.scrollLeft > 1, right = element.scrollLeft + element.clientWidth < element.scrollWidth - 1
      setMore(left && right ? "both" : left ? "left" : right ? "right" : "")
    }
    element.addEventListener("scroll", measure, { passive: true })
    // The observer's first notice comes once the browser has laid the table out; reading it now would lay the page out once more.
    const resize = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(measure) : null
    if (resize) { resize.observe(element); if (element.firstElementChild) resize.observe(element.firstElementChild) }
    else measure()
    return () => { element.removeEventListener("scroll", measure); resize?.disconnect() }
  }, [])
  const decorate = (node: ReactNode): ReactNode => {
    if (!node || typeof node !== "object" || !("props" in node)) return node
    const element = node as React.ReactElement<{ children?: ReactNode; "data-th"?: string }>
    const children = Array.isArray(element.props.children) ? element.props.children : [element.props.children]
    if (element.type === "th") headers.push(plainText(children))
    return element
  }
  // Headers are available before body rows in the parser's output.
  const transform = (node: ReactNode): ReactNode => {
    if (!node || typeof node !== "object" || !("props" in node)) return node
    const element = node as React.ReactElement<{ children?: ReactNode }>
    const children = Array.isArray(element.props.children) ? element.props.children : [element.props.children]
    if (element.type === "th") decorate(element)
    let column = 0
    const next = children.map(child => {
      if (child && typeof child === "object" && "type" in child && child.type === "td") {
        const cell = child as React.ReactElement<{ children?: ReactNode; style?: CSSProperties }>
        const text = plainText(Array.isArray(cell.props.children) ? cell.props.children : [cell.props.children])
        cellChars[column] = Math.max(cellChars[column] ?? 0, text.length)
        return createElement("td", { key: column, "data-th": headers[column++] ?? "", ...(cell.props.style ? { style: cell.props.style } : {}) }, cell.props.children)
      }
      return transform(child)
    })
    return createElement(element.type as string, { ...element.props, key: element.key }, next)
  }
  const rows = children.map(transform)
  // Past eight columns whose cells do not fit the wide frame no cell keeps a word whole, so the table reads as labelled rows;
  // nine narrow columns still fit it and stay a table, as five to eight do.
  const rowEm = headers.reduce((sum, header, index) => sum + Math.max(MIN_COLUMN_EM, Math.min(Math.max(header.length, cellChars[index] ?? 0), WRAPPED_CELL_CHARS) * CHARACTER_EM) + CELL_PADDING_EM, 0)
  const stacked = headers.length > 8 && rowEm > TABLE_BUDGET_EM
  // A table wider than the reading column scrolls sideways in its own box; the box takes focus so a keyboard can scroll it too.
  // Five to eight columns take the pane's width beside the reading column (see pane-styles).
  const wide = headers.length > 4 && !stacked
  return <div className={`ap-table-frame${wide ? " ap-wide-frame" : ""}`} data-more={more || undefined}><div ref={box} className={`ap-table-scroll${wide ? " ap-wide-scroll" : ""}`} role="region" aria-label="Table" tabIndex={0}><table className={`ap-table${headers.length > 4 ? " ap-wide" : ""}${stacked ? " ap-stacked" : ""}`}>{rows}</table></div></div>
})

function plainText(nodes: readonly ReactNode[]): string {
  return nodes.map(node => {
    if (typeof node === "string" || typeof node === "number") return String(node)
    if (!node || typeof node !== "object" || !("props" in node)) return ""
    const text = (node as React.ReactElement<{ text?: unknown }>).props.text
    if (typeof text === "string") return text
    const children = (node as React.ReactElement<{ children?: ReactNode }>).props.children
    return plainText(Array.isArray(children) ? children : [children])
  }).join("")
}

const DIFF_LANGUAGE = /^(?:diff|patch)$/
const PLAIN_LANGUAGE = /^(?:text|log|trace)$/
const LEADING_INDENT = /^\s*/
const HIGHLIGHT_PATTERN = /\/\/.*$|#[^\n]*$|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\b(?:const|let|var|function|return|import|from|export|class|interface|type|async|await|if|else|for|while|throw|new|true|false|null|undefined|def|fn|pub|use|struct|impl)\b|\b\d+(?:\.\d+)?\b/g
const ANSI_COLOURS: Readonly<Record<number, string>> = { 30: "dim", 31: "r", 32: "g", 33: "y", 34: "b", 35: "m", 36: "cy", 37: "w", 90: "dim", 91: "r", 92: "g", 93: "y", 94: "b", 95: "m", 96: "cy", 97: "w" }
const ANSI_CONTROLS = /\x1b\[([0-9;?]*)([@-~])|\x1b\][^\x07]*(?:\x07|\x1b\\)/g

export const PaneCode = memo(function PaneCode({ text, language = "", filename = "", output = false, limit = 14, highlight = true, streaming = false, bare = false }: { readonly text: string; readonly language?: string; readonly filename?: string; readonly output?: boolean; readonly limit?: number; /** The block is still being written: it shows whole, and stays whole once written. */ readonly streaming?: boolean; readonly highlight?: boolean; /** A call's own command or output: its text alone, without the header. */ readonly bare?: boolean }) {
  const clipboard = useContext(PaneClipboardContext)
  const [expanded, setExpanded] = useState(streaming)
  const offer = output ? "Copy output" : "Copy code"
  const [copy, setCopy] = useState(offer)
  const source = useMemo(() => {
    if (language.toLowerCase() === "json") { try { return JSON.stringify(JSON.parse(text), null, 2) } catch { return text } }
    return text
  }, [text, language])
  const lines = useMemo(() => source.split("\n"), [source])
  const hidden = !expanded && lines.length > limit ? lines.length - limit : 0
  const visible = hidden ? output ? lines.slice(-limit) : lines.slice(0, limit) : lines
  const diff = DIFF_LANGUAGE.test(language)
  const numbered = !output && !diff && language !== "json" && lines.length >= 4 && !PLAIN_LANGUAGE.test(language)
  // Code in a language is coloured once its block is closed, and then links nothing; until then its lines are drawn as that
  // plain text, so a path is never a link that the closed block takes away.
  const coloured = Boolean(language) && language !== "text" && language !== "stacktrace" && !diff
  const figure = useRef<HTMLElement | null>(null)
  const copyCode = () => {
    if (!clipboard) { setCopy("Copy unavailable"); return false }
    void clipboard.writeText(source).then(() => setCopy("Copied"), () => setCopy("Copy failed")).then(() => setTimeout(() => setCopy(offer), 1500))
    return true
  }
  useAgentPaneCommands(figure, envelope => {
    if (envelope.handled) return
    if (envelope.command.kind === "disclosure" && hidden) {
      if (envelope.command.target && filename && !filename.toLowerCase().includes(envelope.command.target.toLowerCase())) return
      const next = envelope.command.action === "collapse" ? false : true
      setExpanded(next)
      envelope.handled = true
      envelope.detail = { expanded: next, ...(filename ? { filename } : {}) }
    } else if (envelope.command.kind === "copy") {
      const pane = figure.current?.closest("[data-room-pane], [data-sub-agent-pane], [data-carried-agent]")
      const blocks = pane ? [...pane.querySelectorAll("figure.ap-code")] : []
      const at = figure.current ? blocks.indexOf(figure.current) : -1
      const wanted = envelope.command.index ?? blocks.length - 1
      if (at !== wanted) return
      envelope.handled = true
      if (!copyCode()) { envelope.code = "copy_unavailable"; envelope.message = "Clipboard is unavailable in this pane." }
      else envelope.detail = { copied: true, index: at }
    }
  })
  const more = hidden ? <ActionControl action="pane.disclosure"><button type="button" className={`ap-code-more${output ? " top" : ""}`} onClick={event => { disclose(event.currentTarget.closest<HTMLElement>("figure") ?? event.currentTarget); setExpanded(true) }}>Show {hidden} {output ? "earlier" : "more"} lines</button></ActionControl> : null
  return <figure ref={figure} className={`ap-code${numbered ? " numbered" : ""}${diff ? " diff" : ""}${output ? " term" : ""}${bare ? output ? " bare" : " command" : ""}${hidden ? output ? " clipped-top" : " clipped" : ""}`}>
    {bare ? null : <figcaption className="ap-code-head"><span>{output ? "output" : language || "text"}</span>{filename ? <span className="ap-code-name" data-tooltip={filename} data-tooltip-overflow="">{filename}</span> : null}<span className="ap-code-actions"><ActionControl action="pane.copy"><ToolbarButton className="work-icon-action" label={copy} title={copy} onClick={() => { copyCode() }}><Icon name="copy" /></ToolbarButton></ActionControl></span></figcaption>}
    {output ? more : null}
    <pre><code>{visible.map((line, index) => <span key={index} className={`l${diff ? line.startsWith("+") ? " add" : line.startsWith("-") ? " del" : line.startsWith("@@") ? " hunk" : "" : ""}`} style={{ "--i": line.match(LEADING_INDENT)?.[0].replace(/\t/g, "  ").length ?? 0 } as React.CSSProperties}>{output ? ansiLine(line) : !coloured ? <ReferenceText text={line || "\u200b"} /> : highlight ? highlightedLine(line, language) : line || "\u200b"}</span>)}</code></pre>
    {!output ? more : null}
  </figure>
})

function highlightedLine(line: string, language: string): ReactNode[] {
  const parts: ReactNode[] = []
  let from = 0
  for (const match of line.matchAll(HIGHLIGHT_PATTERN)) {
    if (match.index! > from) parts.push(line.slice(from, match.index))
    const word = match[0]
    const colour = word.startsWith("//") || word.startsWith("#") ? "c" : word.startsWith('"') || word.startsWith("'") ? language === "json" && /^\s*:/.test(line.slice(match.index! + word.length)) ? "k" : "s" : /^\d/.test(word) ? "n" : "k"
    parts.push(<span key={match.index} className={colour}>{word}</span>)
    from = match.index! + word.length
  }
  if (from < line.length) parts.push(line.slice(from))
  return parts.length ? parts : ["\u200b"]
}

function ansiLine(line: string): ReactNode[] {
  if (!line.includes("\x1b")) {
    return [<span key={0} className=""><ReferenceText text={line || "\u200b"} /></span>]
  }
  const parts: ReactNode[] = []
  let className = "", from = 0
  for (const match of line.matchAll(ANSI_CONTROLS)) {
    if (match.index > from) parts.push(<span key={from} className={className}><ReferenceText text={line.slice(from, match.index)} /></span>)
    if (match[2] === "m") for (const code of (match[1] || "0").split(";").map(Number)) { if (code === 0 || code === 39) className = ""; else if (ANSI_COLOURS[code]) className = ANSI_COLOURS[code]! }
    from = match.index! + match[0].length
  }
  parts.push(<span key={from} className={className}><ReferenceText text={line.slice(from) || "\u200b"} /></span>)
  return parts
}

const escapeMath = (value: string) => value.replace(/[&<>"']/g, character => `&#${character.charCodeAt(0)};`)

/**
 * One formula. Its content is only ever set as HTML: the lazy renderer writes KaTeX into the element by its key, and React
 * keeps that, as it sets the same HTML on its next render. The source, with its delimiters, shows until then or if it fails.
 */
const PaneMath = memo(function PaneMath({ tex, markup, display, block }: { readonly tex: string; readonly markup: string; readonly display: boolean; readonly block: boolean }) {
  const key = mathKey(tex, display)
  const cached = cachedMath(key)
  useEffect(() => { if (cachedMath(key) === undefined) requestMath(key, tex, display) }, [key])
  return createElement(block ? "div" : "span", {
    className: display ? "ap-math ap-math-display" : "ap-math",
    "data-math-key": key,
    "data-math-state": typeof cached === "string" ? "done" : cached === null ? "error" : "pending",
    dangerouslySetInnerHTML: { __html: typeof cached === "string" ? cached : escapeMath(`${markup}${tex}${closingMarkup(markup)}`) },
  })
})

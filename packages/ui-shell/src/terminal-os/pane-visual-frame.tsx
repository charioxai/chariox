// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import { reportUiError } from "./ui-error.js"
import { PaneMentionContext } from "./pane-references.js"
import { RoomFileTooLarge } from "@chariox/terminal-domain"
import { ImageUnavailable, imageReadRetryMs } from "./pane-images.js"
import { onPageScreenBlanked, pageScreenIsBlanked } from "./page-screen-blank.js"
import { visualHostUrl, visualPolicy } from "./visual-host.js"

type VisualTheme = { readonly appearance: string; readonly variables: Readonly<Record<string, string>> }

// As for an App's view: scripts in an opaque origin, and no device, payment or fullscreen permission.
const sandbox = "allow-scripts"
const permissions = "camera 'none'; microphone 'none'; geolocation 'none'; display-capture 'none'; payment 'none'; usb 'none'; serial 'none'; bluetooth 'none'; hid 'none'; fullscreen 'none'"
// The page tells the pane its height, its own content's rather than the frame's, so it can also shrink; the pane keeps it within this.
/** How often a page that could not be read is read again while the pane shows its card. */
export const visualPollMs = 15_000
const maxHeight = 2000, minHeight = 80, firstHeight = 360
const sizeScript = `(function(){var h;function z(){var r=document.documentElement,v=Math.ceil(r.scrollHeight>r.clientHeight?r.scrollHeight:r.getBoundingClientRect().height);if(v&&v!==h){h=v;parent.postMessage({chariox:"visual-height",height:v},"*")}}if(window.ResizeObserver)new ResizeObserver(z).observe(document.documentElement);document.addEventListener("DOMContentLoaded",z);addEventListener("load",z)})()`

/** The frame's document: the policy, the pane's theme and the size report come before anything the agent wrote. */
export function visualDocument(html: string, theme: VisualTheme): string {
  const variables = Object.entries(theme.variables).filter(([name]) => /^--[a-z0-9-]+$/.test(name)).map(([name, value]) => `${name}:${value.replace(/[;{}<>"]/g, "")};`).join("")
  const head = `<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${visualPolicy}"><meta name="referrer" content="no-referrer">`
    + `<style>:root{color-scheme:${theme.appearance === "dark" ? "dark" : "light"};${variables}}html{background:transparent;color:var(--ink);font-family:var(--ui-font)}body{margin:0}</style><script>${sizeScript}</script>`
  // Where the agent's own head starts, ignoring markup inside its comments, scripts and styles.
  const scan = html.replace(/<!--[\s\S]*?(?:-->|$)|<(script|style|textarea|title)\b[\s\S]*?(?:<\/\1\s*>|$)/gi, match => " ".repeat(match.length))
  const open = /<head(?:\s[^>]*)?>/i.exec(scan) ?? /<html(?:\s[^>]*)?>/i.exec(scan)
  if (open) {
    const at = open.index + open[0].length
    return html.slice(0, at) + (open[0].toLowerCase().startsWith("<head") ? head : `<head>${head}</head>`) + html.slice(at)
  }
  return `<!doctype html><html><head>${head}</head><body>${html}</body></html>`
}

// The page takes the pane's own colours and type, in light and dark.
const themeTokens = ["--ink", "--muted", "--line", "--accent", "--accent-soft", "--paper", "--panel", "--pane-surface", "--danger", "--status-idle", "--status-unread", "--terminal-prompt", "--ui-font"]
function paneTheme(element: Element | null): VisualTheme & { readonly key: string } {
  const style = element?.ownerDocument.defaultView?.getComputedStyle(element) ?? null
  const appearance = style?.colorScheme.includes("dark") ? "dark" : "light"
  const variables: Record<string, string> = {}
  let key = appearance
  for (const name of themeTokens) {
    const value = style?.getPropertyValue(name).trim() ?? ""
    if (value) {
      variables[name] = value
      key += `\u0000${name}=${value}`
    }
  }
  return { appearance, variables, key }
}

/** An HTML page the agent wrote, drawn where its reply names it; one that cannot be read says so without the reason. */
export const HtmlVisualFrame = memo(function HtmlVisualFrame({ path, caption, wide = false }: { readonly path: string; readonly caption: string; readonly wide?: boolean }) {
  const readVisual = useContext(PaneMentionContext)?.readVisual
  const [page, setPage] = useState<{ readonly html?: string; readonly failed?: "unavailable" | "too large" }>({})
  const [height, setHeight] = useState(firstHeight)
  const [theme, setTheme] = useState<(VisualTheme & { readonly key: string }) | null>(null)
  const box = useRef<HTMLSpanElement>(null), frame = useRef<HTMLIFrameElement>(null)
  useEffect(() => {
    if (!readVisual) { setPage({ failed: "unavailable" }); return }
    let live = true, loaded = false, tooLarge = false, inFlight = false, nextTries = 0
    let retry: ReturnType<typeof setTimeout> | undefined
    const isPaused = () => (typeof document !== "undefined" && document.visibilityState === "hidden") || pageScreenIsBlanked()
    let paused = isPaused()
    const clearRetry = () => { if (retry !== undefined) { clearTimeout(retry); retry = undefined } }
    setPage({})
    const attempt = (tries: number) => {
      if (!live || tooLarge || inFlight || isPaused()) return
      clearRetry()
      inFlight = true
      nextTries = tries
      void readVisual(path).then(({ html }) => {
        inFlight = false
        if (!live) return
        loaded = true
        clearRetry()
        setPage(previous => previous.html === html ? previous : { html })
      }, error => {
        inFlight = false
        if (!live) return
        if (error instanceof RoomFileTooLarge) {
          tooLarge = true
          clearRetry()
          reportUiError("visual", error)
          setPage({ failed: "too large" })
          return
        }
        // A refresh read on return for an already-loaded page leaves the shown page intact and retries every 15s until it succeeds.
        if (loaded) {
          if (!isPaused()) retry = setTimeout(() => attempt(nextTries), visualPollMs)
          return
        }
        nextTries = tries + 1
        // A page the agent is still writing is read again before it counts as unavailable; after that the card says so, and the
        // page is still read on a slow poll while the pane is visible and unblanked, and once when the person comes back.
        const wait = imageReadRetryMs[tries]
        if (wait !== undefined) {
          if (!isPaused()) retry = setTimeout(() => attempt(nextTries), wait)
          return
        }
        if (tries === imageReadRetryMs.length) { reportUiError("visual", error); setPage({ failed: "unavailable" }) }
        if (!isPaused()) retry = setTimeout(() => attempt(nextTries), visualPollMs)
      })
    }
    const syncActivity = () => {
      if (!live || tooLarge) return
      const nowPaused = isPaused()
      if (nowPaused) { paused = true; clearRetry(); return }
      const returned = paused
      paused = false
      // A loaded page stops background polling, but reads once on return so a rewritten or half-written file updates.
      if (loaded && !returned) return
      if (!inFlight) attempt(loaded ? imageReadRetryMs.length + 1 : nextTries)
    }
    if (!isPaused()) attempt(0)
    document.addEventListener("visibilitychange", syncActivity)
    const stopBlank = onPageScreenBlanked(syncActivity)
    return () => {
      live = false
      clearRetry()
      document.removeEventListener("visibilitychange", syncActivity)
      stopBlank()
    }
  }, [readVisual, path])
  // Sample computed CSS variables once when the page loads and only re-sample on theme attribute or color-scheme changes,
  // avoiding synchronous getComputedStyle reads on iframe height updates or unrelated re-renders.
  const hasHtml = page.html !== undefined
  useLayoutEffect(() => {
    if (!hasHtml) return
    const host = box.current?.closest(".terminal-os") ?? null
    const sample = () => {
      const next = paneTheme(host)
      setTheme(current => current && current.key === next.key ? current : next)
    }
    sample()
    const cleanups: (() => void)[] = []
    const win = host?.ownerDocument.defaultView ?? (typeof window !== "undefined" ? window : null)
    const ObserverCtor = win?.MutationObserver ?? (typeof MutationObserver !== "undefined" ? MutationObserver : null)
    if (ObserverCtor) {
      const observer = new ObserverCtor(sample)
      const attrFilter = ["class", "style", "data-theme", "data-appearance"]
      if (host) observer.observe(host, { attributes: true, attributeFilter: attrFilter })
      const docEl = host?.ownerDocument.documentElement ?? (typeof document !== "undefined" ? document.documentElement : null)
      if (docEl && docEl !== host) observer.observe(docEl, { attributes: true, attributeFilter: attrFilter })
      cleanups.push(() => observer.disconnect())
    }
    const media = win && typeof win.matchMedia === "function" ? win.matchMedia("(prefers-color-scheme: dark)") : null
    if (media && typeof media.addEventListener === "function") {
      media.addEventListener("change", sample)
      cleanups.push(() => media.removeEventListener("change", sample))
    }
    return () => { for (const cleanup of cleanups) cleanup() }
  }, [hasHtml])
  // The frame's document, in the pane's theme as drawn now; a new one loads the host again.
  const shown = useMemo(
    () => page.html !== undefined && theme !== null ? visualDocument(page.html, theme) : undefined,
    [page.html, theme],
  )
  const posted = useRef(shown); posted.current = shown
  useEffect(() => {
    if (!page.html) return
    const listen = (event: MessageEvent) => {
      const target = frame.current?.contentWindow
      const data = event.data as { chariox?: unknown; height?: unknown } | null
      if (!target || event.source !== target) return
      if (data?.chariox === "visual-ready" && posted.current !== undefined) { target.postMessage({ chariox: "visual-page", html: posted.current }, "*"); return }
      if (data?.chariox !== "visual-height" || typeof data.height !== "number" || !Number.isFinite(data.height)) return
      setHeight(Math.min(maxHeight, Math.max(minHeight, Math.ceil(data.height))))
    }
    window.addEventListener("message", listen)
    return () => window.removeEventListener("message", listen)
  }, [page.html])
  if (page.failed) return <ImageUnavailable caption={caption} kind="Visual" state={page.failed} />
  return <span ref={box} className={`ap-figure ap-visual${wide ? " wide" : ""}`}>
    {shown === undefined
      ? <span className="ap-thumbnail ap-image-loading" role="status" aria-busy aria-label={`Loading ${caption}`} />
      : <iframe key={shown} ref={frame} title={caption} sandbox={sandbox} allow={permissions} referrerPolicy="no-referrer" src={visualHostUrl} style={{ height: `${height}px` }} />}
  </span>
})

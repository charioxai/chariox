// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A ```mermaid block in a reply, drawn by the lazily loaded Mermaid chunk in the page's light or dark theme.
// Until it is drawn, and when Mermaid cannot draw it, the block reads as its code; a failure is only logged.
import { memo, useEffect, useState, useSyncExternalStore, type ReactNode } from "react"
import { SvgFigure } from "./pane-images.js"

declare const __CHARIOX_MERMAID_RENDERER_URL__: string | undefined

type Render = (source: string, dark: boolean) => Promise<string | null>

let renderer: Promise<Render | null> | null = null
let rendererForTests: Render | null = null
const drawn = new Map<string, string | null>()
const maxDrawn = 64

function readDrawn(key: string): string | null | undefined {
  if (!drawn.has(key)) return undefined
  const value = drawn.get(key)!
  drawn.delete(key)
  drawn.set(key, value)
  return value
}

function writeDrawn(key: string, value: string | null): void {
  drawn.delete(key)
  drawn.set(key, value)
  while (drawn.size > maxDrawn) {
    const oldest = drawn.keys().next().value
    if (oldest === undefined) break
    drawn.delete(oldest)
  }
}

function loadRenderer(): Promise<Render | null> {
  if (rendererForTests) return Promise.resolve(rendererForTests)
  const url = typeof __CHARIOX_MERMAID_RENDERER_URL__ === "string" && __CHARIOX_MERMAID_RENDERER_URL__ ? __CHARIOX_MERMAID_RENDERER_URL__ : null
  if (!url) return Promise.resolve(null)
  // A failed load is tried again by the next diagram.
  renderer ??= import(/* @vite-ignore */ url).then((module: { renderMermaid?: Render }) => module.renderMermaid ?? null, error => { renderer = null; throw error })
  return renderer
}

export function setMermaidRendererForTests(render: Render | null): void {
  rendererForTests = render
  renderer = null
  drawn.clear()
}

type ThemeWatch = { readonly listeners: Set<() => void>; observer: MutationObserver | null }
const themeWatches = new WeakMap<Document, ThemeWatch>()

const subscribeTheme = (change: () => void) => {
  const doc = document
  const view = doc.defaultView
  if (!view) return () => {}
  let watch = themeWatches.get(doc)
  if (!watch) {
    watch = { listeners: new Set(), observer: null }
    themeWatches.set(doc, watch)
  }
  watch.listeners.add(change)
  if (!watch.observer) {
    const current = watch
    current.observer = new view.MutationObserver(() => {
      for (const listener of current.listeners) listener()
    })
    current.observer.observe(doc.documentElement, { attributes: true, attributeFilter: ["data-theme"] })
  }
  return () => {
    watch.listeners.delete(change)
    if (watch.listeners.size === 0 && watch.observer) {
      watch.observer.disconnect()
      watch.observer = null
    }
  }
}
const darkTheme = () => document.documentElement.dataset.theme === "dark"

export const MermaidFigure = memo(function MermaidFigure({ source, caption, showCaption, code }: { readonly source: string; readonly caption: string; readonly showCaption: boolean; readonly code: ReactNode }) {
  const dark = useSyncExternalStore(subscribeTheme, darkTheme, () => false)
  const key = `${dark ? "1" : "0"}:${source}`
  const [svg, setSvg] = useState<{ readonly key: string; readonly svg: string | null } | null>(() => {
    const cached = readDrawn(key)
    return cached !== undefined ? { key, svg: cached } : null
  })
  useEffect(() => {
    const cached = readDrawn(key)
    if (cached !== undefined) {
      setSvg(previous => previous?.key === key && previous.svg === cached ? previous : { key, svg: cached })
      return
    }
    let current = true
    void loadRenderer().then(render => render ? render(source, dark) : null).then(result => {
      writeDrawn(key, result)
      if (current) setSvg(previous => previous?.key === key && previous.svg === result ? previous : { key, svg: result })
    }, error => console.warn("Could not draw the Mermaid diagram", error instanceof Error ? error.message : String(error)))
    return () => { current = false }
  }, [key, source, dark])
  // A theme change keeps the drawn diagram until it is drawn again in the new theme.
  const shown = svg && (svg.key === key || svg.svg) ? svg.svg : null
  return shown ? <SvgFigure source={shown} caption={caption} showCaption={showCaption} /> : <>{code}</>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"

// The room a page's own scrollbar takes beside its document. The kernel measures it on the real page and reports it with the
// `gutter` operation, zero in its Chrome unless a page asks for `scrollbar-gutter: stable` or a skin on a kernel that shows bars.
// The copy lays the document out beside an invisible bar of exactly that width, so its text wraps where the page's does. No other
// element takes room: `scrollbar-width: none`, important and in a layer, beats what a page declares, important or not. The page's
// scroll position is shown by the viewer's overlay thumbs (kernel-browser/mirror-scroll-thumbs.ts).
export type Mirror2Gutter = { width: number; hidden: [boolean, boolean] }
/** What a document the kernel reported nothing for has. */
export const NO_GUTTER: Mirror2Gutter = { width: 0, hidden: [false, false] }

const parts = ':root::-webkit-scrollbar-thumb,:root::-webkit-scrollbar-track,:root::-webkit-scrollbar-corner,:root::-webkit-scrollbar-button'

// Row 2423: W3C/Chromium UA fullscreen layout & ::backdrop rules at zero layer specificity so author
// :fullscreen / ::backdrop rules override defaults while top-layer box geometry matches Chromium.
const fullscreenUaLayer = `@layer chariox-native-fullscreen{
:where(:not(:root)[chariox-fullscreen]){position:fixed!important;inset:0!important;margin:0!important;box-sizing:border-box!important;min-width:0!important;max-width:none!important;min-height:0!important;max-height:none!important;width:100%!important;height:100%!important;transform:none!important;border:0;padding:0;background:transparent;overflow:visible;color:inherit}
:where(iframe[chariox-fullscreen]){border:0!important;padding:0!important}
:where(video[chariox-fullscreen],img[chariox-fullscreen],canvas[chariox-fullscreen]){object-fit:contain;background:${structure["fullscreen-backdrop"]}}
:where([chariox-fullscreen])::backdrop{position:fixed;inset:0;background:${structure["fullscreen-backdrop"]}}
}`

// Row 2925: disable Chrome's native link-drag hijack on ordinary links so dragging inside a link selects text
// cleanly while explicit draggable="true" links and images inside links keep forwarding drags.
const linkSelectionLayer = `@layer chariox-mirror-selection{
:where(a[href]:not([draggable="true"])){-webkit-user-drag:none;user-drag:none}
}`

/** Chrome and Safari lay a styled bar out at its own width on every platform, overlay scrollbars included. */
export function nativeScrollbarStyle(width = 0): string {
  return (width > 0 ? `@layer chariox-native-scrollbar{
:where(:not(:root)){scrollbar-width:none!important}
:root{scrollbar-width:auto!important;scrollbar-color:auto!important}
:root::-webkit-scrollbar{all:initial!important;width:${width}px!important;height:0!important}
${parts}{all:initial!important}
}` : `@layer chariox-native-scrollbar{
:where(*){scrollbar-width:none!important}
}`) + '\n' + fullscreenUaLayer + '\n' + linkSelectionLayer
}

const hiddenScrollbars = new WeakMap<Document, { x: boolean; y: boolean }>()
/** Axes whose viewport scrollbar the page itself hides (scrollbar-width: none or ::-webkit-scrollbar). */
export function hiddenViewportScrollbars(doc: Document): { x: boolean; y: boolean } {
  return hiddenScrollbars.get(doc) ?? { x: false, y: false }
}

/** Gives a mirrored document the room the kernel measured. `frame`: the element that shows the main document. */
export function applyScrollbarRoom(doc: Document, gutter: Mirror2Gutter, frame?: HTMLIFrameElement): void {
  const style = doc.head?.querySelector<HTMLStyleElement>('style[data-chariox-native-scrollbar]')
  if (!style) return
  const css = nativeScrollbarStyle(gutter.width)
  if (style.textContent !== css) style.textContent = css
  hiddenScrollbars.set(doc, { x: gutter.hidden[0], y: gutter.hidden[1] })
  if (frame) paintRoom(doc, gutter.width, frame)
}

const transparent = (color: string | undefined): boolean =>
  !color || color === 'transparent' || /^(?:[^,]+,){3}\s*0(?:\.0+)?\s*\)$/.test(color) || /\/\s*0(?:\.0+)?%?\s*\)$/.test(color)

// An invisible bar shows the frame element's own background, not the document's canvas: the page's canvas colour is painted across
// the room itself. The frame's base stays the native backdrop, so a translucent page background is never laid over itself.
function paintRoom(doc: Document, width: number, frame: HTMLIFrameElement): void {
  const paint = { colorScheme: '', backgroundColor: 'white', backgroundImage: '', backgroundPosition: '', backgroundSize: '', backgroundRepeat: '' }
  const view = doc.defaultView
  if (width > 0 && view) {
    const root = view.getComputedStyle(doc.documentElement), scheme = root.colorScheme ?? ''
    const dark = /\bdark\b/.test(scheme) && !/\blight\b/.test(scheme)
    paint.colorScheme = dark ? 'dark' : 'light'
    if (dark) paint.backgroundColor = 'Canvas'
    const color = transparent(root.backgroundColor) && doc.body ? view.getComputedStyle(doc.body).backgroundColor : root.backgroundColor
    if (!transparent(color)) {
      const both = root.scrollbarGutter.includes('both-edges'), twice = (value: string): string => both ? `${value}, ${value}` : value
      paint.backgroundImage = twice(`linear-gradient(${color}, ${color})`)
      paint.backgroundPosition = both ? 'left top, right top' : root.direction === 'rtl' ? 'left top' : 'right top'
      paint.backgroundSize = twice(`${width}px 100%`)
      paint.backgroundRepeat = 'no-repeat'
    }
  }
  for (const [name, value] of Object.entries(paint) as Array<[keyof typeof paint, string]>) if (frame.style[name] !== value) frame.style[name] = value
}

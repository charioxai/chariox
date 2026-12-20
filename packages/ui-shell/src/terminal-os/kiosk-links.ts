// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useState } from "react"

// Row 840/1070/1374: a locked-down device (the OnePlus kiosk) opens this app and its sign-in only; its browser policy blocks every
// other site. External http(s) web links open inside the Chariox Browser brought to front when available; otherwise (no Browser
// host/machine, or non-web schemes) the link stays here instead: its address is copied, and a plain notice says it opens outside Chariox.
// The device says so once, in its start URL (`kiosk=1`, written by the device's lockdown); the window remembers it across reloads.

const kioskKey = "chariox.kiosk"

/** Whether this window is a locked-down device's: its start URL says so, or an earlier load of the same window did. */
export function kioskWindow(view: Window, href: string): boolean {
  let start = false
  try { start = new URL(href).searchParams.get("kiosk") === "1" } catch { /* not a URL: not a kiosk start */ }
  try {
    if (start) view.sessionStorage.setItem(kioskKey, "1")
    return start || view.sessionStorage.getItem(kioskKey) === "1"
  } catch { return start }
}

/** Home and new kiosk windows carry the inset but only the launch URL (or local Mode A session) identifies this device.
 * Read the remembered identity only in a kiosk window. Ordinary tabs never opt in by sharing storage. */
export function kioskPhone(view: Window, href: string, fallbackMachine?: string | null) {
  if (!kioskWindow(view, href)) return null
  const params = new URL(href).searchParams
  const start = params.get("kiosk") === "1"
  let machine = start ? params.get("machine")?.trim() : null
  let localWifi = start && params.get("local_wifi") === "1"
  let inset = start ? params.get("top_inset") : null
  try {
    if (start) view.sessionStorage.setItem("chariox.kiosk.wifi", localWifi && machine ? machine : "")
    if (machine) view.localStorage.setItem("chariox.kiosk.machine", machine)
    else machine = view.localStorage.getItem("chariox.kiosk.machine")
    if (!machine && fallbackMachine?.trim()) machine = fallbackMachine.trim()
    if (!start) localWifi = view.sessionStorage.getItem("chariox.kiosk.wifi") === machine
    if (inset) view.localStorage.setItem("chariox.kiosk.inset", inset)
    else inset = view.localStorage.getItem("chariox.kiosk.inset")
  } catch {
    if (!machine && fallbackMachine?.trim()) machine = fallbackMachine.trim()
  }
  const height = Number(inset)
  return machine ? { machine, localWifi, height: height > 0 && height <= 128 ? height : null } : null
}

// The managed Home page can open before the launch window has saved this phone's identity.
export function useKioskPhone(view: Window | null, href: string, fallbackMachine?: string | null) {
  const [phone, setPhone] = useState(() => view && kioskPhone(view, href, fallbackMachine))
  useLayoutEffect(() => {
    if (!view || phone) return
    const read = () => setPhone(kioskPhone(view, href, fallbackMachine))
    const changed = (event: StorageEvent) => {
      if (event.key === "chariox.kiosk.machine") read()
    }
    view.addEventListener("storage", changed)
    read()
    return () => view.removeEventListener("storage", changed)
  }, [view, href, phone, fallbackMachine])
  return phone
}

/** Whether a URL is an http(s) web address safe to open in the Chariox Browser (never credentials or non-web schemes). */
function webAddress(url: URL): boolean {
  return (url.protocol === "https:" || url.protocol === "http:") && !url.username && !url.password
}

/** The address a link leads to when it leaves this app's site, else null (same-site, in-page and non-web links stay as they are). */
export function outsideAddress(view: Window, href: string): URL | null {
  let url: URL
  try { url = new URL(href, view.location.href) } catch { return null }
  if (url.protocol !== "https:" && url.protocol !== "http:") return null
  return url.origin === view.location.origin ? null : url
}

/** Stay in the same window for the app's own destinations. Open external web links in Chariox Browser when available; otherwise copy. */
export async function openKioskLink(
  view: Window,
  href: string,
  announce: (message: string) => void,
  openOutside?: (url: URL) => boolean,
): Promise<boolean> {
  let url: URL
  try { url = new URL(href, view.document.baseURI) } catch { return false }
  if (url.origin === view.location.origin && (url.protocol === "https:" || url.protocol === "http:")) {
    view.location.assign(url.href)
    return true
  }
  if (url.protocol === "javascript:" || url.protocol === "data:" || url.protocol === "vbscript:") return false
  if (webAddress(url) && openOutside?.(url)) return true
  return copyOutsideLink(view, url, announce)
}

async function copyOutsideLink(view: Window, url: URL, announce: (message: string) => void): Promise<boolean> {
  const notice = "This link opens outside Chariox on this device."
  try {
    await view.navigator.clipboard.writeText(url.href)
  } catch {
    announce(notice)
    return false
  }
  announce(notice + " Its link is copied.")
  return true
}

/** Cover script-created links and windows too. Let the app handle menus and search, without Chromium's own UI. */
export function keepLinksInKiosk(
  view: Window,
  announce: (message: string) => void,
  openOutside?: (url: URL) => boolean,
): () => void {
  const doc = view.document
  const contextMenu = (event: Event) => event.preventDefault()
  const find = (event: KeyboardEvent) => {
    if (event.key === "F3" || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f")) event.preventDefault()
  }
  const openOrCopy = (url: URL) => {
    if (webAddress(url) && openOutside?.(url)) return
    void copyOutsideLink(view, url, announce)
  }
  const click = (event: MouseEvent) => {
    if (event.defaultPrevented || (event.type === "click" ? event.button !== 0 : event.button !== 1)) return
    const link = (event.target as Element | null)?.closest?.("a[href]") as HTMLAnchorElement | null
    const url = link && !link.hasAttribute("download") ? outsideAddress(view, link.getAttribute("href")!) : null
    if (!url) return
    event.preventDefault()
    openOrCopy(url)
  }
  const open = view.open
  const kioskOpen = (...args: Parameters<Window["open"]>) => {
    const target = args[0] === undefined ? null : outsideAddress(view, String(args[0]))
    if (!target) return open.apply(view, args)
    openOrCopy(target)
    return null
  }
  view.open = kioskOpen as Window["open"]
  doc.addEventListener("contextmenu", contextMenu)
  doc.addEventListener("keydown", find)
  doc.addEventListener("click", click, true)
  doc.addEventListener("auxclick", click, true)
  return () => {
    doc.removeEventListener("contextmenu", contextMenu)
    doc.removeEventListener("keydown", find)
    doc.removeEventListener("click", click, true)
    doc.removeEventListener("auxclick", click, true)
    if (view.open === kioskOpen) view.open = open
  }
}

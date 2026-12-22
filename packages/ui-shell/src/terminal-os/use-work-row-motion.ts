// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react"
import type { RoomBanner } from "@chariox/terminal-domain"

type WorkRow = { readonly banner: RoomBanner; readonly leaving: boolean }

const sameRows = (rows: readonly WorkRow[], banners: readonly RoomBanner[]) =>
  rows.length === banners.length && rows.every((row, index) => !row.leaving && row.banner === banners[index])

/** Keep a removed stripe only for its exit; it is inert as soon as the kernel removes it. */
export function useWorkRowMotion(stack: RefObject<HTMLElement | null>, banners: readonly RoomBanner[]): readonly WorkRow[] {
  const [rows, setRows] = useState<readonly WorkRow[]>(() => banners.map(banner => ({ banner, leaving: false })))
  const rowsRef = useRef(rows)
  rowsRef.current = rows
  const timers = useRef(new Map<string, ReturnType<typeof setTimeout>>())
  const positions = useRef(new Map<string, number>())
  const wanted = useRef(banners)
  wanted.current = banners
  const reduced = () => stack.current?.ownerDocument.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)").matches
  const hidden = () => {
    const el = stack.current
    return !el || el.ownerDocument.hidden || Boolean(el.closest("[hidden]"))
  }
  const remember = () => {
    positions.current = new Map([...(stack.current?.querySelectorAll<HTMLElement>("[data-banner-id]") ?? [])].map(element => [element.dataset.bannerId!, element.getBoundingClientRect().top]))
  }
  // Until the stripes are first painted nobody has seen them anywhere: a change shows them where they stand, unmeasured, since
  // measuring would only force the page's layout early (a reload draws the Room in the same task as the whole shell, often twice).
  const painted = useRef(false)
  useEffect(() => {
    const view = stack.current?.ownerDocument.defaultView
    if (typeof view?.requestAnimationFrame !== "function") { painted.current = true; return }
    const frame = view.requestAnimationFrame(() => { painted.current = true })
    return () => view.cancelAnimationFrame(frame)
  }, [])
  useLayoutEffect(() => {
    if (sameRows(rowsRef.current, banners)) return
    if (!painted.current || hidden()) {
      positions.current.clear()
      for (const timer of timers.current.values()) clearTimeout(timer)
      timers.current.clear()
      setRows(previous => sameRows(previous, banners) ? previous : banners.map(banner => ({ banner, leaving: false })))
      return
    }
    remember()
    const ids = new Set(banners.map(banner => banner.id))
    for (const id of ids) { clearTimeout(timers.current.get(id)); timers.current.delete(id) }
    setRows(previous => {
      const next = banners.map(banner => ({ banner, leaving: false }))
      for (const [index, row] of previous.entries()) {
        if (ids.has(row.banner.id) || reduced()) continue
        next.splice(Math.min(index, next.length), 0, { banner: row.banner, leaving: true })
        if (!timers.current.has(row.banner.id)) timers.current.set(row.banner.id, setTimeout(() => {
          timers.current.delete(row.banner.id)
          if (hidden()) positions.current.clear()
          else remember()
          setRows(current => current.filter(item => item.banner.id !== row.banner.id || wanted.current.some(banner => banner.id === item.banner.id)))
        }, 150))
      }
      return next
    })
  }, [banners])
  useLayoutEffect(() => {
    if (reduced() || hidden() || rows.length === 0 || positions.current.size === 0) {
      positions.current.clear()
      return
    }
    const elements = [...(stack.current?.querySelectorAll<HTMLElement>("[data-banner-id]") ?? [])]
    for (const element of elements) {
      const before = positions.current.get(element.dataset.bannerId!)
      if (before === undefined) continue
      const delta = before - element.getBoundingClientRect().top
      if (Math.abs(delta) > 0.5 && typeof element.animate === "function") element.animate([{ transform: `translateY(${delta}px)` }, { transform: "none" }], { duration: 180, easing: "cubic-bezier(.2, 0, 0, 1)" })
    }
    const added = [...elements].reverse().find(element => !positions.current.has(element.dataset.bannerId!))
    if (added && stack.current) stack.current.scrollTop = stack.current.scrollHeight
  }, [rows])
  useLayoutEffect(() => () => { for (const timer of timers.current.values()) clearTimeout(timer) }, [])
  return rows
}

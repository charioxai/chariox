// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Thin overlay scroll indicator (Row 1078); loaded strictly with the lazy agents-panel and phone-start chunks.
import { useCallback, useEffect, useRef, type RefObject } from "react"

const SCROLL_FADE_MS = 1000
const THUMB_INSET_PX = 4
const THUMB_MIN_PX = 28

/** Drives a thin overlay scrollbar thumb while a list scrolls, fading it out after ~1 s of idle. */
export function useScrollIndicator(
  listRef: RefObject<HTMLElement | null>,
  thumbRef: RefObject<HTMLElement | null>,
): () => void {
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const observerRef = useRef<MutationObserver | null>(null)
  const stopObserving = useCallback(() => {
    observerRef.current?.disconnect()
    observerRef.current = null
  }, [])
  useEffect(() => () => {
    stopObserving()
    if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
  }, [stopObserving])
  return useCallback(() => {
    const list = listRef.current, thumb = thumbRef.current
    if (!list || !thumb) return
    const maxScroll = list.scrollHeight - list.clientHeight
    if (maxScroll <= 1 || list.clientHeight <= 0) {
      if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
      stopObserving()
      delete thumb.dataset.scrolling
      return
    }
    const track = Math.max(0, list.clientHeight - THUMB_INSET_PX * 2)
    const height = Math.max(THUMB_MIN_PX, Math.min(track, Math.round((list.clientHeight / list.scrollHeight) * track)))
    const maxTop = Math.max(0, track - height)
    const top = THUMB_INSET_PX + Math.round((Math.min(Math.max(list.scrollTop, 0), maxScroll) / maxScroll) * maxTop)
    thumb.style.height = `${height}px`
    thumb.style.transform = `translate3d(0, ${top}px, 0)`
    thumb.dataset.scrolling = "true"
    if (!observerRef.current) {
      const Observer = list.ownerDocument.defaultView?.MutationObserver
      if (Observer) {
        const observer = new Observer(() => {
          const currentThumb = thumbRef.current
          if (!currentThumb || !currentThumb.dataset.scrolling) { stopObserving(); return }
          if (list.scrollHeight - list.clientHeight <= 1) {
            if (timerRef.current) { clearTimeout(timerRef.current); timerRef.current = null }
            stopObserving()
            delete currentThumb.dataset.scrolling
          }
        })
        observer.observe(list, { childList: true, subtree: true })
        observerRef.current = observer
      }
    }
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => {
      timerRef.current = null
      stopObserving()
      if (thumbRef.current) delete thumbRef.current.dataset.scrolling
    }, SCROLL_FADE_MS)
  }, [listRef, thumbRef, stopObserving])
}

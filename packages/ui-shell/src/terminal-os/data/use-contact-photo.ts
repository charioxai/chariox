// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The photos of the contacts a window shows, read from its machine once the avatar comes into view: a few at a time, kept in memory
// while the window is open. A name never waits for a photo.
import { createContext, useContext, useEffect, useState, type RefObject } from "react"
import { structure } from "@chariox/terminal-os-model"

export interface ContactPhotos {
  /** An address of the photo for an `<img>`. */
  url(sha256: string): Promise<string>
  /** Calls `ask` once, when a photo that could not be read may be there now. Answers how to take that back. */
  whenMore(ask: () => void): () => void
  /** Photos came to the machine: asks again for those that could not be read. */
  readAgain(): void
  /** Gives back the memory of every photo read. */
  release(): void
}

const photosAtOnce = 4
const photosKept = 300

export function contactPhotos(read: (sha256: string) => Promise<Uint8Array<ArrayBuffer>>): ContactPhotos {
  const urls = new Map<string, Promise<string>>()
  const waiting: (() => void)[] = []
  const missing = new Set<() => void>()
  let reading = 0
  let came = 0
  const forget = (sha256: string, url: Promise<string>) => {
    urls.delete(sha256)
    void url.then(address => URL.revokeObjectURL(address), () => undefined)
  }
  const inTurn = async (sha256: string): Promise<string> => {
    if (reading >= photosAtOnce) await new Promise<void>(start => waiting.push(start))
    else reading++
    try {
      for (;;) {
        const before = came
        try {
          return URL.createObjectURL(new Blob([await read(sha256)]))
        } catch (error) {
          // It may have come while this read was on its way.
          if (came === before) throw error
        }
      }
    } finally {
      // The next one takes this one's place.
      const next = waiting.shift()
      if (next) next()
      else reading--
    }
  }
  return {
    url: sha256 => {
      const known = urls.get(sha256)
      if (known) return known
      const url = inTurn(sha256)
      urls.set(sha256, url)
      // One that could not be read is asked for again the next time it is shown.
      url.catch(() => { if (urls.get(sha256) === url) urls.delete(sha256) })
      const [oldest] = urls
      if (urls.size > photosKept && oldest) forget(...oldest)
      return url
    },
    whenMore: ask => {
      missing.add(ask)
      return () => { missing.delete(ask) }
    },
    readAgain: () => {
      came++
      const asking = [...missing]
      missing.clear()
      for (const ask of asking) ask()
    },
    release: () => { for (const [sha256, url] of [...urls]) forget(sha256, url) },
  }
}

export const ContactPhotosContext = createContext<ContactPhotos | null>(null)

/** The photo's address once it is read and `element` has come near the screen; until then, and without one, null. */
export function useContactPhoto(element: RefObject<HTMLElement | null>, sha256: string | undefined): string | null {
  const photos = useContext(ContactPhotosContext)
  const [shown, setShown] = useState<{ readonly sha256: string; readonly url: string } | null>(null)
  useEffect(() => {
    const target = element.current
    if (!photos || !sha256 || !target) return
    let live = true
    let forget = () => {}
    const show = () => {
      photos.url(sha256).then(
        url => { if (live) setShown({ sha256, url }) },
        // It may still be on its way from another machine.
        () => { if (live) forget = photos.whenMore(show) },
      )
    }
    const View = target.ownerDocument.defaultView?.IntersectionObserver
    const view = View && new View(entries => {
      if (!entries.some(entry => entry.isIntersecting)) return
      view?.disconnect()
      show()
    }, { rootMargin: structure["size-200"] })
    if (view) view.observe(target)
    else show()
    return () => {
      live = false
      forget()
      view?.disconnect()
    }
  }, [photos, sha256, element])
  return shown && shown.sha256 === sha256 ? shown.url : null
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useState, type ReactNode } from "react"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { newestBrowserPicture } from "./last-picture.js"

/** BROWSER-UX-COLD-OPEN: until the view knows which Tab it shows, the Browser paints the last picture it had; `children` when there is none. */
export function NewestPicture({ children }: { children: ReactNode }) {
  const [image, setImage] = useState<string | null>(null)
  const marker = useCallback((element: HTMLElement | null) => {
    // The Room's window, or the Browser's own window: each names its machine.
    const place = element?.closest<HTMLElement>("[data-room-window], [data-browser-kernel]")?.dataset
    const kernel = place?.roomKernelId ?? place?.browserKernel
    setImage(kernel ? newestBrowserPicture(kernel) : null)
  }, [])
  return <><i hidden ref={marker} />{image ? <img className="kernel-browser-page-picture" alt="" draggable={false} src={image} ref={element => { if (element) excludeCaptureNode(element) }} /> : children}</>
}

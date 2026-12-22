// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, memo, useContext, type ComponentPropsWithoutRef } from "react"

export const KioskWifiContext = createContext<string | null>(null)
export const KioskLinkContext = createContext<((href: string) => Promise<boolean>) | null>(null)

/** Chromium previews href on hover and focus, before a click can be intercepted. In the kiosk keep the
 * destination out of the DOM from the first render, including links focused when a menu opens. */
export const ShellLink = memo(function ShellLink(props: ComponentPropsWithoutRef<"a"> & { href: string }) {
  const navigate = useContext(KioskLinkContext)
  if (!navigate) return <a {...props} />
  const { href, title, download, target, rel, onClick, onKeyDown, ...rest } = props
  return <a {...rest} role={props.role ?? "link"} tabIndex={0}
    onKeyDown={event => {
      onKeyDown?.(event)
      if (event.key === "Enter" && !event.defaultPrevented) {
        event.preventDefault()
        event.currentTarget.click()
      }
    }}
    onClick={event => {
      onClick?.(event)
      if (event.defaultPrevented) return
      event.preventDefault()
      if (download && href.startsWith("blob:")) {
        const save = event.currentTarget.ownerDocument.createElement("a")
        save.download = download
        save.href = href
        save.click()
      } else void navigate(href)
    }}
  />
})

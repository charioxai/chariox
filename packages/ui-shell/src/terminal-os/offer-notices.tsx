// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ShellLink, KioskLinkContext } from "./shell-link.js"
import { runtimeCardClass } from "@chariox/kernel-client/runtime-card-types"
// What an App's offer left behind when the browser could not carry it out: the payload with a control that works on a fresh click.
import { memo, useContext, useEffect, useMemo } from "react"
import { ActionControl } from "./action-control.js"
import type { OfferNotice } from "./app-offers.js"

const FileLink = memo(function FileLink({ notice }: { readonly notice: Extract<OfferNotice, { kind: "file" }> }) {
  const url = useMemo(() => URL.createObjectURL(new Blob([Uint8Array.from(atob(notice.contentsBase64), char => char.charCodeAt(0))])), [notice])
  useEffect(() => () => URL.revokeObjectURL(url), [url])
  return <ShellLink className="work-icon-action work-choice primary" data-action="save-offered-file" href={url} download={notice.name}>Save {notice.name}</ShellLink>
})

export const OfferNotices = memo(function OfferNotices({ notices, onDismiss, copy }: { readonly notices: readonly OfferNotice[]; readonly onDismiss: (id: string) => void; readonly copy: (text: string) => void }) {
  const kioskLink = useContext(KioskLinkContext)
  return (
    <>
      {notices.map(notice => {
        const card = runtimeCardClass(notice.kind) !== undefined
        const Row = card ? "article" : "div"
        return <Row key={notice.id} className={card ? "agent-work-item" : "pane-work-status"} role={card ? undefined : "status"} data-work-choice={card ? "true" : undefined} data-offer-notice={notice.kind}>
          <span className="work-kind">App</span>
          <span className="work-copy">
            <span>
              {notice.kind === "open_link" ? kioskLink ? "Link not copied." : <>Your browser blocked the new tab. The link: <code className="inline">{notice.url}</code></> : null}
              {notice.kind === "clipboard_write" ? <>Your browser did not copy the text: <code className="inline">{JSON.stringify(notice.text)}</code></> : null}
              {notice.kind === "file" ? <>Your browser did not save {notice.name}.</> : null}
            </span>
          </span>
          <span className="work-actions">
            {notice.kind === "open_link" && (kioskLink
              ? <ActionControl action="room.offer"><button type="button" className="work-icon-action work-choice primary" data-action="open-offered-link" onClick={async () => { if (await kioskLink(notice.url)) onDismiss(notice.id) }}>Copy link</button></ActionControl>
              : <ShellLink className="work-icon-action work-choice primary" data-action="open-offered-link" href={notice.url} target="_blank" rel="noopener noreferrer">Open link</ShellLink>)}
            {notice.kind === "clipboard_write" ? <ActionControl action="room.offer"><button type="button" className="work-icon-action work-choice primary" data-action="copy-offered-text" onClick={() => copy(notice.text)}>Copy text</button></ActionControl> : null}
            {notice.kind === "file" ? <FileLink notice={notice} /> : null}
            <ActionControl action="room.offer"><button type="button" className="work-icon-action work-choice" data-action="dismiss-offer-notice" onClick={() => onDismiss(notice.id)}>Dismiss</button></ActionControl>
          </span>
        </Row>
      })}
    </>
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The contacts that may be one person each, and the person's answer to every pair. Chariox joins none of them by itself.
import { memo, useRef } from "react"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { contactDisplayName, type Contact, type ContactPair } from "@chariox/terminal-domain/contacts"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { ContactAvatar } from "./contact-avatar.js"

const PairRow = memo(function PairRow({ contact }: { readonly contact: Contact }) {
  const says = [
    ...contact.phones.map(phone => formatDialNumber(phone.number)),
    ...contact.emails.map(email => email.address),
    ...contact.organization ? [contact.organization] : [],
  ]
  return (
    <div className="contacts-card-row">
      <ContactAvatar contact={contact} size="sm" />
      <div className="contacts-row-body">
        <span className="contacts-row-name">{contactDisplayName(contact)}</span>
        <span className="contacts-row-sub">{says.join(" · ") || "No phone or email"}</span>
      </div>
    </div>
  )
})

export const ContactPairsView = memo(function ContactPairsView({
  pairs,
  busy,
  onBack,
  onAnswer,
}: {
  readonly pairs: readonly ContactPair[]
  readonly busy: boolean
  readonly onBack: () => void
  readonly onAnswer: (pair: ContactPair, same: boolean) => void
}) {
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(rootRef, compact, "button:not(:disabled)", ".contacts-detail-scroll")
  return (
    <div ref={rootRef} className="contacts-root" data-contacts-pairs>
      <header className="contacts-header">
        <div className="contacts-header-left">
          <ToolbarButton
            className="contacts-circle-btn"
            data-action="contacts-pairs-back"
            data-phone-page-back
            label="Back to Contacts"
            onClick={onBack}
          >
            <Icon name="chevron" className="contacts-back-icon" />
          </ToolbarButton>
        </div>
        <h2 className="contacts-header-title">Duplicates</h2>
        <div className="contacts-header-right" />
      </header>
      <div className="contacts-detail-scroll">
        {pairs.length === 0 ? (
          <div className="contacts-empty-box"><p>No possible duplicates.</p></div>
        ) : pairs.map(pair => (
          <section key={`${pair.one.id} ${pair.other.id}`} className="contacts-card" aria-label="Possible duplicate" data-contact-pair>
            <PairRow contact={pair.one} />
            <PairRow contact={pair.other} />
            <div className="contacts-confirm-row">
              <span>The same person?</span>
              <div className="contacts-notice-actions">
                <OpenArea
                  className="contacts-pill-btn"
                  data-action="contact-pair-apart"
                  disabled={busy}
                  onClick={() => onAnswer(pair, false)}
                >
                  No
                </OpenArea>
                <OpenArea
                  className="contacts-pill-btn"
                  data-action="contact-pair-same"
                  data-primary="true"
                  disabled={busy}
                  onClick={() => onAnswer(pair, true)}
                >
                  Yes, join them
                </OpenArea>
              </div>
            </div>
          </section>
        ))}
      </div>
    </div>
  )
})

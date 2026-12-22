// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef, useState } from "react"
import { contactDisplayName, type Contact } from "@chariox/terminal-domain/contacts"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { Icon } from "../../icon.js"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { ContactAvatar } from "./contact-avatar.js"

export const ContactDetailView = memo(function ContactDetailView({
  contact,
  busy,
  onBack,
  backLabel,
  onEdit,
  onCall,
  onMessage,
  onToggleFavorite,
  onToggleMyCard,
  onExportSingle,
  onDelete,
}: {
  readonly contact: Contact
  readonly busy: boolean
  readonly backLabel: string
  readonly onBack: () => void
  readonly onEdit: () => void
  readonly onCall?: (number: string) => void
  readonly onMessage?: (number: string) => void
  readonly onToggleFavorite: () => void
  readonly onToggleMyCard: () => void
  readonly onExportSingle: () => void
  readonly onDelete: () => void
}) {
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(rootRef, compact, "button:not(:disabled)", ".contacts-detail-scroll")
  const [confirmDelete, setConfirmDelete] = useState(false)
  const displayName = contactDisplayName(contact)
  const primaryPhone = contact.phones[0]?.number ?? null
  const primaryEmail = contact.emails[0]?.address ?? null

  return (
    <div ref={rootRef} className="contacts-root" data-contacts-detail={contact.id}>
      <header className="contacts-header">
        <div className="contacts-header-left">
          <button
            type="button"
            className="contacts-circle-btn"
            data-action="contacts-detail-back"
            data-phone-page-back
            aria-label={backLabel}
            onClick={onBack}
          >
            <Icon name="chevron" className="contacts-back-icon" />
          </button>
        </div>
        <h2 className="contacts-header-title">{contact.is_me ? "My Card" : "Contact"}</h2>
        <div className="contacts-header-right">
          <button
            type="button"
            className="contacts-pill-btn"
            data-action="contacts-detail-edit"
            disabled={busy}
            onClick={onEdit}
          >
            Edit
          </button>
        </div>
      </header>

      <div className="contacts-detail-scroll">
        <section className="contacts-detail-hero">
          <ContactAvatar contact={contact} size="lg" />
          <h3 className="contacts-detail-name" data-contact-detail-name>{displayName}</h3>
          {contact.organization ? (
            <span className="contacts-detail-org" data-contact-detail-org>{contact.organization}</span>
          ) : null}
          {contact.is_me ? (
            <span className="contacts-import-badge" data-contact-mycard-badge>My Card</span>
          ) : null}
        </section>

        <div className="contacts-detail-actions" role="group" aria-label="Contact actions">
          <button
            type="button"
            className="contacts-action-tile"
            data-action="contact-detail-message"
            disabled={busy || !primaryPhone || !onMessage}
            onClick={() => primaryPhone && onMessage?.(primaryPhone)}
          >
            <Icon name="messages" />
            <span className="contacts-action-label">message</span>
          </button>
          <button
            type="button"
            className="contacts-action-tile"
            data-action="contact-detail-call"
            disabled={busy || !primaryPhone || !onCall}
            onClick={() => primaryPhone && onCall?.(primaryPhone)}
          >
            <Icon name="phone" />
            <span className="contacts-action-label">call</span>
          </button>
          {primaryEmail ? (
            <a
              className="contacts-action-tile"
              data-action="contact-detail-mail"
              href={`mailto:${encodeURIComponent(primaryEmail)}`}
            >
              <Icon name="mail" />
              <span className="contacts-action-label">mail</span>
            </a>
          ) : (
            <button
              type="button"
              className="contacts-action-tile"
              data-action="contact-detail-mail"
              disabled
            >
              <Icon name="mail" />
              <span className="contacts-action-label">mail</span>
            </button>
          )}
          <button
            type="button"
            className="contacts-action-tile"
            data-action="contact-detail-favorite"
            data-active={contact.favorite ? "true" : "false"}
            aria-pressed={contact.favorite}
            disabled={busy}
            onClick={onToggleFavorite}
          >
            <Icon name="star" />
            <span className="contacts-action-label">{contact.favorite ? "favourite" : "favourite"}</span>
          </button>
        </div>

        {contact.phones.length > 0 ? (
          <section className="contacts-card" aria-label="Phone numbers">
            {contact.phones.map((phone, index) => (
              <div key={`${phone.number}-${index}`} className="contacts-card-row">
                <div className="contacts-card-field">
                  <span className="contacts-card-label">{phone.label ?? "phone"}</span>
                  <button
                    type="button"
                    className="contacts-card-value"
                    data-action="contact-phone-call"
                    disabled={busy || !onCall}
                    onClick={() => onCall?.(phone.number)}
                  >
                    {formatDialNumber(phone.number)}
                  </button>
                </div>
                {onMessage ? (
                  <button
                    type="button"
                    className="contacts-circle-btn"
                    data-action="contact-phone-message"
                    aria-label={`Message ${formatDialNumber(phone.number)}`}
                    disabled={busy}
                    onClick={() => onMessage(phone.number)}
                  >
                    <Icon name="messages" />
                  </button>
                ) : null}
              </div>
            ))}
          </section>
        ) : null}

        {contact.emails.length > 0 ? (
          <section className="contacts-card" aria-label="Email addresses">
            {contact.emails.map((email, index) => (
              <div key={`${email.address}-${index}`} className="contacts-card-row">
                <div className="contacts-card-field">
                  <span className="contacts-card-label">{email.label ?? "email"}</span>
                  <a className="contacts-card-value" href={`mailto:${encodeURIComponent(email.address)}`}>
                    {email.address}
                  </a>
                </div>
              </div>
            ))}
          </section>
        ) : null}

        {contact.aliases.length > 0 || contact.handles.length > 0 ? (
          <section className="contacts-card" aria-label="Other names">
            {contact.aliases.map(alias => (
              <div key={alias} className="contacts-card-row">
                <div className="contacts-card-field">
                  <span className="contacts-card-label">also called</span>
                  <span className="contacts-card-value-plain">{alias}</span>
                </div>
              </div>
            ))}
            {contact.handles.map(handle => (
              <div key={`${handle.namespace} ${handle.value}`} className="contacts-card-row">
                <div className="contacts-card-field">
                  <span className="contacts-card-label">{handle.namespace}</span>
                  <span className="contacts-card-value-plain">{handle.value}</span>
                </div>
              </div>
            ))}
          </section>
        ) : null}

        {contact.note ? (
          <section className="contacts-card" aria-label="Notes">
            <div className="contacts-card-row">
              <div className="contacts-card-field">
                <span className="contacts-card-label">notes</span>
                <span className="contacts-card-value-plain" data-contact-detail-note>{contact.note}</span>
              </div>
            </div>
          </section>
        ) : null}

        <section className="contacts-card" aria-label="More actions">
          <button
            type="button"
            className="contacts-card-action-btn"
            data-action="contact-toggle-favorite-row"
            disabled={busy}
            onClick={onToggleFavorite}
          >
            {contact.favorite ? "Remove from Favourites" : "Add to Favourites"}
          </button>
          <button
            type="button"
            className="contacts-card-action-btn"
            data-action="contact-toggle-mycard"
            disabled={busy}
            onClick={onToggleMyCard}
          >
            {contact.is_me ? "Remove as My Card" : "Make This My Card"}
          </button>
          <button
            type="button"
            className="contacts-card-action-btn"
            data-action="contact-export-vcard"
            disabled={busy}
            onClick={onExportSingle}
          >
            Export Contact (.vcf)
          </button>
        </section>

        <section className="contacts-card" aria-label="Delete contact">
          {confirmDelete ? (
            <div className="contacts-confirm-row" data-contact-delete-confirm>
              <span>Delete {displayName}?</span>
              <div className="contacts-notice-actions">
                <button
                  type="button"
                  className="contacts-pill-btn"
                  disabled={busy}
                  onClick={() => setConfirmDelete(false)}
                >
                  Cancel
                </button>
                <button
                  type="button"
                  className="contacts-pill-btn"
                  data-action="contact-confirm-delete"
                  disabled={busy}
                  onClick={onDelete}
                >
                  Delete
                </button>
              </div>
            </div>
          ) : (
            <button
              type="button"
              className="contacts-card-action-btn"
              data-action="contact-request-delete"
              data-danger="true"
              disabled={busy}
              onClick={() => setConfirmDelete(true)}
            >
              Delete Contact
            </button>
          )}
        </section>
      </div>
    </div>
  )
})

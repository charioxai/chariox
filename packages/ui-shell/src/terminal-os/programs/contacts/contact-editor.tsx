// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../../../design-system/ToolbarButton.js"
import { Checkbox } from "../../../design-system/Checkbox.js"
import { CardActionButton } from "../../../design-system/CardActionButton.js"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { ChoiceRow } from "../../choice-row.js"
import { memo, useRef, useState } from "react"
import type { Contact, ContactDraft, ContactEmailLabel, ContactPhoneLabel } from "@chariox/terminal-domain"
import { Icon } from "../../icon.js"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { ContactAvatar } from "./contact-avatar.js"

const PHONE_LABELS: readonly ContactPhoneLabel[] = ["mobile", "home", "work", "other"]
const EMAIL_LABELS: readonly ContactEmailLabel[] = ["home", "work", "other"]

interface PhoneRow {
  readonly number: string
  readonly label: ContactPhoneLabel
}

interface EmailRow {
  readonly address: string
  readonly label: ContactEmailLabel
}

export const ContactEditorView = memo(function ContactEditorView({
  initial,
  defaultMyCard = false,
  busy,
  onCancel,
  onSave,
}: {
  readonly initial: Contact | null
  readonly defaultMyCard?: boolean
  readonly busy: boolean
  readonly onCancel: () => void
  readonly onSave: (draft: ContactDraft) => void
}) {
  const compact = useCompact()
  const formRef = useRef<HTMLFormElement>(null)
  useFastTouchTap(formRef, compact, "button:not(:disabled)", ".contacts-detail-scroll")
  const [name, setName] = useState(initial?.name ?? "")
  const [organization, setOrganization] = useState(initial?.organization ?? "")
  const [phones, setPhones] = useState<readonly PhoneRow[]>(() =>
    initial && initial.phones.length > 0
      ? initial.phones.map(p => ({ number: p.number, label: p.label ?? "mobile" }))
      : [{ number: "", label: "mobile" }],
  )
  const [emails, setEmails] = useState<readonly EmailRow[]>(() =>
    initial && initial.emails.length > 0
      ? initial.emails.map(e => ({ address: e.address, label: e.label ?? "home" }))
      : [],
  )
  const [note, setNote] = useState(initial?.note ?? "")
  const [favorite, setFavorite] = useState(initial?.favorite ?? false)
  const [isMe, setIsMe] = useState(initial?.is_me ?? defaultMyCard)

  const hasContent =
    name.trim().length > 0 ||
    phones.some(p => p.number.trim().length > 0) ||
    emails.some(e => e.address.trim().length > 0)

  const handleSubmit = (event: React.FormEvent) => {
    event.preventDefault()
    if (!hasContent || busy) return
    onSave({
      // What the editor does not show stays as it is.
      aliases: initial?.aliases ?? [],
      handles: initial?.handles ?? [],
      photo: initial?.photo,
      name: name.trim(),
      organization: organization.trim() || undefined,
      phones: phones
        .map(p => ({ number: p.number.trim(), label: p.label }))
        .filter(p => p.number.length > 0),
      emails: emails
        .map(e => ({ address: e.address.trim(), label: e.label }))
        .filter(e => e.address.length > 0),
      note: note.trim() || undefined,
      favorite,
      is_me: isMe,
    })
  }

  return (
    <form ref={formRef} className="contacts-root" data-contacts-editor onSubmit={handleSubmit}>
      <header className="contacts-header">
        <div className="contacts-header-left">
          <OpenArea
            className="contacts-pill-btn"
            data-action="contacts-editor-cancel"
            data-phone-page-back
            disabled={busy}
            onClick={onCancel}
          >
            Cancel
          </OpenArea>
        </div>
        <h2 className="contacts-header-title">
          {initial ? "Edit Contact" : defaultMyCard ? "My Card" : "New Contact"}
        </h2>
        <div className="contacts-header-right">
          <button
            type="submit"
            className="contacts-pill-btn"
            data-action="contacts-editor-save"
            data-primary="true"
            disabled={busy || !hasContent}
          >
            Done
          </button>
        </div>
      </header>

      <div className="contacts-detail-scroll">
        <div className="contacts-detail-hero">
          <ContactAvatar
            contact={{
              name,
              phones,
              emails,
              ...(initial?.photo ? { photo: initial.photo } : {}),
            }}
            size="lg"
          />
        </div>

        <section className="contacts-card" aria-label="Identity">
          <input
            type="text"
            className="contacts-field-input contacts-field-input-divider"
            aria-label="Full name"
            placeholder="Name"
            data-contact-field="name"
            value={name}
            onChange={event => setName(event.target.value)}
            autoFocus
          />
          <div className="contacts-card-row" style={{ padding: 0, borderBottom: 0 }}>
            <input
              type="text"
              className="contacts-field-input"
              aria-label="Company"
              placeholder="Company"
              data-contact-field="organization"
              value={organization}
              onChange={event => setOrganization(event.target.value)}
            />
          </div>
        </section>

        <section className="contacts-card" aria-label="Phone numbers">
          {phones.map((phone, index) => (
            <div key={index} className="contacts-editor-pair">
              <ChoiceRow
                label={`Phone ${index + 1} label`}
                value={phone.label}
                disabled={busy}
                options={PHONE_LABELS.map(value => ({ value, label: value }))}
                change={label => setPhones(rows => rows.map((row, i) =>
                  i === index ? { ...row, label: label as ContactPhoneLabel } : row))}
              />
              <input
                type="tel"
                className="contacts-field-input"
                aria-label={`Phone ${index + 1}`}
                placeholder="Phone"
                data-contact-field={`phone-${index}`}
                value={phone.number}
                onChange={event =>
                  setPhones(prev =>
                    prev.map((row, idx) => (idx === index ? { ...row, number: event.target.value } : row)),
                  )
                }
              />
              <ToolbarButton
                className="contacts-remove-row-btn"
                label={`Remove phone ${index + 1}`}
                onClick={() => setPhones(prev => prev.filter((_, idx) => idx !== index))}
              >
                <Icon name="minus" />
              </ToolbarButton>
            </div>
          ))}
          <CardActionButton
            data-action="contact-add-phone"
            onClick={() => setPhones(prev => [...prev, { number: "", label: "mobile" }])}
          >
            + add phone
          </CardActionButton>
        </section>

        <section className="contacts-card" aria-label="Email addresses">
          {emails.map((email, index) => (
            <div key={index} className="contacts-editor-pair">
              <ChoiceRow
                label={`Email ${index + 1} label`}
                value={email.label}
                disabled={busy}
                options={EMAIL_LABELS.map(value => ({ value, label: value }))}
                change={label => setEmails(rows => rows.map((row, i) =>
                  i === index ? { ...row, label: label as ContactEmailLabel } : row))}
              />
              <input
                type="email"
                className="contacts-field-input"
                aria-label={`Email ${index + 1}`}
                placeholder="Email"
                data-contact-field={`email-${index}`}
                value={email.address}
                onChange={event =>
                  setEmails(prev =>
                    prev.map((row, idx) => (idx === index ? { ...row, address: event.target.value } : row)),
                  )
                }
              />
              <ToolbarButton
                className="contacts-remove-row-btn"
                label={`Remove email ${index + 1}`}
                onClick={() => setEmails(prev => prev.filter((_, idx) => idx !== index))}
              >
                <Icon name="minus" />
              </ToolbarButton>
            </div>
          ))}
          <CardActionButton
            data-action="contact-add-email"
            onClick={() => setEmails(prev => [...prev, { address: "", label: "home" }])}
          >
            + add email
          </CardActionButton>
        </section>

        <section className="contacts-card" aria-label="Notes">
          <textarea
            className="contacts-field-textarea"
            aria-label="Notes"
            placeholder="Notes"
            data-contact-field="note"
            value={note}
            onChange={event => setNote(event.target.value)}
          />
        </section>

        <section className="contacts-card" aria-label="Contact options">
          <label className="contacts-toggle-row">
            <span>Favourite</span>
            <Checkbox
              data-contact-field="favorite"
              checked={favorite}
              onChange={event => setFavorite(event.target.checked)}
            />
          </label>
          <label className="contacts-toggle-row">
            <span>My Card</span>
            <Checkbox
              data-contact-field="is_me"
              checked={isMe}
              onChange={event => setIsMe(event.target.checked)}
            />
          </label>
        </section>
      </div>
    </form>
  )
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// What the Contacts list says about the phone's own address book: while its contacts are added, when that failed, and when many of
// them are gone from it at once. Nothing is said while both are the same.
import { memo } from "react"
import type { ContactBookState } from "@chariox/terminal-domain/contacts"

const Answer = memo(function Answer({ action, label, primary = false, busy, onPress }: {
  readonly action: string
  readonly label: string
  readonly primary?: boolean
  readonly busy: boolean
  readonly onPress: () => void
}) {
  return (
    <button
      type="button"
      className="contacts-pill-btn"
      data-action={action}
      {...primary && { "data-primary": "true" }}
      disabled={busy}
      onClick={onPress}
    >
      {label}
    </button>
  )
})

export const ContactBookNotice = memo(function ContactBookNotice({ book, busy, onTakeOver, onAnswerGone }: {
  readonly book: ContactBookState | null
  readonly busy: boolean
  readonly onTakeOver: () => void
  readonly onAnswerGone: (deleted: boolean) => void
}) {
  if (book?.state === "not_taken_over" || book?.state === "taking_over") {
    return (
      <div className="contacts-notice" role="status" data-contacts-book={book.state}>
        <span>Adding the contacts of this phone's address book…</span>
      </div>
    )
  }
  if (book?.state === "take_over_failed") {
    return (
      <div className="contacts-notice" data-tone="danger" role="status" data-contacts-book={book.state}>
        <span>The contacts of this phone's address book could not be added yet. They are all still in it, and Chariox keeps trying.</span>
        <div className="contacts-notice-actions">
          <Answer action="contacts-book-retry" label="Try now" busy={busy} onPress={onTakeOver} />
        </div>
      </div>
    )
  }
  if (book?.state === "many_gone") {
    return (
      <div className="contacts-notice" data-tone="danger" role="alert" data-contacts-book={book.state}>
        <span>{book.gone} of {book.known} contacts are gone from this phone's address book. Did you delete them there?</span>
        <div className="contacts-notice-actions">
          <Answer action="contacts-book-deleted" label="Yes, delete here too" busy={busy} onPress={() => onAnswerGone(true)} />
          <Answer action="contacts-book-lost" label="No, put them back" primary busy={busy} onPress={() => onAnswerGone(false)} />
        </div>
      </div>
    )
  }
  return null
})

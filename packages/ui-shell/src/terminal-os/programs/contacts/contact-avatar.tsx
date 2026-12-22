// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import { contactInitials, type ContactSummary } from "@chariox/terminal-domain/contacts"

export const ContactAvatar = memo(function ContactAvatar({
  contact,
  size = "sm",
}: {
  readonly contact: Pick<ContactSummary, "name" | "phones" | "emails" | "photo_data_url">
  readonly size?: "xs" | "sm" | "md" | "lg"
}) {
  return (
    <span className="contacts-avatar" data-size={size} aria-hidden="true">
      {contact.photo_data_url ? (
        <img src={contact.photo_data_url} alt="" draggable={false} />
      ) : (
        <span>{contactInitials(contact)}</span>
      )}
    </span>
  )
})

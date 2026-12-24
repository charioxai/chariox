// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef } from "react"
import { contactInitials, type Contact } from "@chariox/terminal-domain/contacts"
import { useContactPhoto } from "../../data/use-contact-photo.js"

export const ContactAvatar = memo(function ContactAvatar({
  contact,
  size = "sm",
}: {
  readonly contact: Pick<Contact, "name" | "phones" | "emails" | "photo">
  readonly size?: "xs" | "sm" | "md" | "lg"
}) {
  const ref = useRef<HTMLSpanElement>(null)
  const photo = useContactPhoto(ref, contact.photo)
  return (
    <span ref={ref} className="contacts-avatar" data-size={size} aria-hidden="true">
      {photo ? (
        <img src={photo} alt="" draggable={false} />
      ) : (
        <span>{contactInitials(contact)}</span>
      )}
    </span>
  )
})

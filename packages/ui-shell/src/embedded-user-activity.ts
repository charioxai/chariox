// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Embedded App and Browser iframes do not bubble pointer or key events to the shell document.
// They emit this document-scoped signal so transient unlocked panels (Row 2501) can clear.
export const EMBEDDED_USER_ACTIVITY_EVENT = "chariox:embedded-user-activity"

export function notifyEmbeddedUserActivity(doc: Document | null | undefined): void {
  if (!doc) return
  const EventCtor = doc.defaultView?.Event ?? Event
  doc.dispatchEvent(new EventCtor(EMBEDDED_USER_ACTIVITY_EVENT))
}

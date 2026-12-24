// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The kernel's code for every request it refuses because it can no longer save (row 2135). Its sentence is the registered one; the state is known by the code alone. */
export const savingStoppedCode = "saving_stopped"

/** The same state, answered to someone who has no notice about it, such as a guest in a Room of that machine: the notice goes to its owner only. */
export const savingStoppedGuestCode = "saving_stopped_guest"

/** Said beside each refusal: the machine's one notice explains the state and what to do. A guest is not pointed to a notice they do not have. */
export const savingStoppedAdvice = (guest: boolean): string => guest ? "Its owner has a notice about it." : "Its notice in the Notification center says what to do now."

/** Whether an Inbox card is the machine's own notice of that state. */
export const savingStoppedNotice = (cardId: string): boolean => /^kernel-presence:.*:saving_stopped:\d+$/.test(cardId)

/** Whether the machine refused because it can no longer save: an error with the code, or the text the client made of it. */
export function savingStopped(failure: unknown): boolean {
  if (typeof failure === "string") return /\(code=saving_stopped(_guest)?\b/.test(failure)
  if (typeof failure !== "object" || failure === null) return false
  const { code, message } = failure as { readonly code?: unknown; readonly message?: unknown }
  return code === savingStoppedCode || code === savingStoppedGuestCode || typeof message === "string" && savingStopped(message)
}

/** Whether that refusal was given to someone who is not the machine's owner. */
export function savingStoppedForGuest(failure: unknown): boolean {
  if (typeof failure === "string") return /\(code=saving_stopped_guest\b/.test(failure)
  if (typeof failure !== "object" || failure === null) return false
  const { code, message } = failure as { readonly code?: unknown; readonly message?: unknown }
  return code === savingStoppedGuestCode || typeof message === "string" && savingStoppedForGuest(message)
}

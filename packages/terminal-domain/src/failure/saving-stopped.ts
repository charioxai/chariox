// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** The kernel's code for every request it refuses because it can no longer save (row 2135). Its sentence is the registered one; the state is known by the code alone. */
export const savingStoppedCode = "saving_stopped"

/** Said beside each refusal: the machine's one notice explains the state and what to do. */
export const savingStoppedAdvice = "Its notice in the Notification center says what to do now."

/** What the machine's own notice says of the state: `restart` only when the kernel knows that a restart clears it; null for any other card. */
export function savingStoppedNotice(cardId: string): "restart" | "standing" | null {
  const state = /^kernel-presence:.*:(saving_stopped(?:_restart)?):\d+$/.exec(cardId)?.[1]
  return state === undefined ? null : state === "saving_stopped_restart" ? "restart" : "standing"
}

/** Whether the machine refused because it can no longer save: an error with the code, or the text the client made of it. */
export function savingStopped(failure: unknown): boolean {
  if (typeof failure === "string") return /\(code=saving_stopped\b/.test(failure)
  if (typeof failure !== "object" || failure === null) return false
  const { code, message } = failure as { readonly code?: unknown; readonly message?: unknown }
  return code === savingStoppedCode || typeof message === "string" && savingStopped(message)
}

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Fixed text for the kernel's passkey refusals (protocol 392). */
export const PASSKEY_REQUIRED_TEXT = "Enter your Chariox passkey to approve."

const PASSKEY_REFUSALS = {
  PASSKEY_REJECTED: "That passkey is not correct.",
  PASSKEY_RATE_LIMITED: "Too many wrong passkeys. Wait before trying again.",
  PASSKEY_UNAVAILABLE: "Critical approvals need the Chariox vault and its passphrase on the machine.",
  PASSKEY_REQUIRED: PASSKEY_REQUIRED_TEXT,
} as const

/** The kernel names a passkey refusal by its code inside the error message. */
export function passkeyRefusal(message: string): { readonly code: keyof typeof PASSKEY_REFUSALS; readonly text: string } | null {
  const code = (Object.keys(PASSKEY_REFUSALS) as (keyof typeof PASSKEY_REFUSALS)[]).find(candidate => message.includes(candidate))
  return code ? { code, text: PASSKEY_REFUSALS[code] } : null
}

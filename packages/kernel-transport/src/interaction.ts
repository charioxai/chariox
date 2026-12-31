// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** The approve answer's `custom_reply` for an access grant that ends with its agent (protocol 614). */
export const UNTIL_AGENT_EXITS = "until_exit"
export type AccessLifetime = number | typeof UNTIL_AGENT_EXITS

/** Kernel protocol 392: the Chariox passkey (the vault passphrase) for a
 * `requires_passkey` choice, and an optional window (1 to 15 minutes) in which
 * the owner's critical approvals need no passkey. The request is end-to-end
 * encrypted to the kernel; the relay only sees ciphertext. */
export type InteractionPasskeyProof = {
  readonly passkey: string
  readonly rememberMinutes?: number | null
  readonly accessLifetime?: AccessLifetime
}

/** An outside agent's Vault value request is answered with the value itself; it is no passkey.
 * Like every request it is end-to-end encrypted to the kernel. */
export type InteractionSecretAnswer = { readonly secret: string }

/** Protocol 1101 (row 2409): one sanitized file payload supplied in RespondToInteraction.files. */
export type InteractionFileReply = {
  readonly name: string
  readonly contents_base64: string
  readonly mime_type?: string
}

export function respondToInteractionRequest(
  sessionId: string,
  interactionId: string,
  choiceId: string,
  customReply?: string | null,
  proof?: InteractionPasskeyProof | null,
  files?: readonly InteractionFileReply[] | null,
  username?: string | null,
) {
  return {
    RespondToInteraction: {
      session_id: sessionId,
      interaction_id: interactionId,
      choice_id: choiceId,
      custom_reply: proof?.accessLifetime ? String(proof.accessLifetime) : customReply ?? null,
      ...(username ? { username } : {}),
      ...(proof ? {
        passkey: proof.passkey,
        ...(proof.rememberMinutes ? { passkey_remember_minutes: proof.rememberMinutes } : {}),
      } : {}),
      ...(files && files.length > 0 ? { files } : {}),
    },
  }
}

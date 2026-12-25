// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Everything the person reads about copying a login and unlocking the Vault for it. A wording change is an edit here.
import { providerFamilyName } from "../launch/provider-catalog.js"
import type { ProviderAccountCopyOffer } from "./copy.js"

export const copyWording = {
  /** The Settings row that copies a login from another machine. */
  offer: (offer: ProviderAccountCopyOffer) => `Copy the ${providerName(offer.provider)} login "${offer.label}" from ${offer.source_label}`,
  copied: (offer: ProviderAccountCopyOffer) => `${providerName(offer.provider)} login "${offer.label}" copied from ${offer.source_label}`,
  copying: "Copying…",
  copyFailed: "Login copy failed. Reconnect the source machine and retry.",
  unlock: {
    /** The Vault window's and Settings' own unlock, which names the machine it opens. */
    machineLabel: (machine: string) => `Vault passphrase of ${machine}`,
    dialog: "Vault passphrase",
    unavailable: "The Vault could not be unlocked. Try again.",
  },
  /** Unlock or create was pressed with nothing in the field. */
  emptyPassphrase: "Enter a passphrase.",
  /** The Vault panel's own unlock, with no login to copy. */
  panelUnlock: { label: "Enter the Vault passphrase", action: "Unlock", dialog: "Vault passphrase", kernel: "this machine" },
  /** A machine with no Vault: the owner gives it one right in the popup. */
  create: {
    label: (machine: string) => `New Vault passphrase for ${machine}`,
    confirm: "Repeat the passphrase",
    action: "Create Vault",
    dialog: "Create Vault",
    mismatch: "The passphrases are not the same.",
    samePassphrase: (machine: string) => `Use the same passphrase as ${machine}`,
    unavailable: "The Vault could not be created. Try again.",
  },
} as const

/** The sentence under the field for an unlock the kernel refused; its own sentence names the wait. */
export function vaultUnlockRefusal(code: string | null, kernelMessage: string, kernel: string): string {
  switch (code) {
    case "vault_passphrase_wrong": return `Wrong passphrase for ${kernel}. Try again.`
    case "vault_unlock_rate_limited": return kernelMessage
    default: return copyWording.unlock.unavailable
  }
}

export const providerName = (provider: string) => providerFamilyName(provider)

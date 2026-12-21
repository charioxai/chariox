// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type CarrierMode = "auto" | "direct" | "relay"
/** `none` is a link without a direct carrier (the kernel offers none, or the browser cannot use one). */
export type LinkCarrier = {
  readonly kernelId: string
  readonly carrier: "direct" | "relay" | "blocked" | "none" | "down"
  readonly mode: CarrierMode | null
  readonly detail: string | null
}

/** The open kernel links of this page, as the composition root's carrier reports them. */
export type LinkCarriers = {
  readonly snapshot: () => readonly LinkCarrier[]
  readonly subscribe: (listener: () => void) => () => void
  readonly setMode: (kernelId: string, mode: CarrierMode) => Promise<void>
}

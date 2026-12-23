// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Answering an App's offer or request for files from its card, in a Room's pane or in the notification center.
import type { InteractionActions } from "./interaction-stripes.js"
import type { HostOffer, OfferNotice, OfferTab } from "./app-offers.js"

export interface OfferHost {
  readonly kioskLink: ((href: string) => Promise<boolean>) | null
  readonly grant: (operationId: string, files: Parameters<NonNullable<InteractionActions["grantFiles"]>>[1]) => Promise<void>
  readonly take: (operationId: string) => Promise<HostOffer>
  readonly takeFile: (operationId: string) => Promise<{ readonly name: string; readonly contentsBase64: string }>
  /** What the browser could not carry out: kept with a control that works on a fresh click. */
  readonly keep: (notice: OfferNotice) => void
  readonly done?: () => Promise<void>
}

export function offerActions(host: OfferHost): Required<Pick<InteractionActions, "grantFiles" | "acceptHostAction" | "saveFile">> {
  return {
    grantFiles: async (interaction, files) => {
      const operationId = interaction.filePick?.operationId
      if (!operationId) throw new Error("This request is not for files. Refresh before trying again.")
      await host.grant(operationId, files)
    },
    acceptHostAction: async interaction => {
      const operationId = interaction.hostAction?.operationId
      if (!operationId) throw new Error("This offer is not an App action. Refresh before trying again.")
      // A link opens in a tab the click itself reserves (this runs before any await), so the browser still counts the gesture.
      const reserved = !host.kioskLink && interaction.message.includes("Exact URL:") ? window.open("", "_blank") as unknown as OfferTab | null : null
      let offer, offers
      // The chunk that carries the offer out loads first: the kernel's offer is taken once, so a chunk that fails to load leaves it to accept again.
      try { offers = await import("./app-offers.js"); offer = await host.take(operationId) } catch (error) { reserved?.close(); throw error }
      const notice = await offers.carryOutHostOffer(operationId, offer, { kioskLink: host.kioskLink, clipboard: window.navigator.clipboard, open: url => window.open(url, "_blank") as unknown as OfferTab | null }, reserved)
      if (notice) host.keep(notice)
      await host.done?.()
    },
    saveFile: async interaction => {
      const operationId = interaction.fileExport?.operationId
      if (!operationId) throw new Error("This offer is not a file. Refresh before trying again.")
      const file = await host.takeFile(operationId)
      try {
        const bytes = Uint8Array.from(atob(file.contentsBase64), char => char.charCodeAt(0))
        const link = document.createElement("a")
        link.href = URL.createObjectURL(new Blob([bytes]))
        link.download = file.name
        link.click()
        URL.revokeObjectURL(link.href)
      } catch { host.keep({ id: operationId, kind: "file", name: file.name, contentsBase64: file.contentsBase64 }) }
      await host.done?.()
    },
  }
}

export const keepNotice = (notice: OfferNotice) => (current: readonly OfferNotice[]): readonly OfferNotice[] => [...current.filter(item => item.id !== notice.id), notice]

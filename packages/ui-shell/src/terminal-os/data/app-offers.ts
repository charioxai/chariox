// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Data-layer adapter for answering an App's host offer or file request over a kernel link.
import { grantAppFiles, takeAppFile, takeAppHostAction, type KernelId, type Navigator } from "@chariox/terminal-domain"
import type { OfferNotice } from "../app-offers.js"
import { offerActions } from "../offer-actions.js"

export function kernelOfferActions(
  navigator: Pick<Navigator, "requestKernel">,
  kernelId: KernelId,
  roomId: string,
  host: {
    readonly kioskLink: ((href: string) => Promise<boolean>) | null
    readonly keep: (notice: OfferNotice) => void
  },
) {
  const send = (request: Record<string, unknown>) => navigator.requestKernel(kernelId, request as Parameters<Navigator["requestKernel"]>[1])
  return offerActions({
    kioskLink: host.kioskLink,
    grant: (operationId, files) => grantAppFiles(send, roomId, operationId, files),
    take: operationId => takeAppHostAction(send, roomId, operationId),
    takeFile: operationId => takeAppFile(send, roomId, operationId),
    keep: host.keep,
  })
}

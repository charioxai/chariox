// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createElement, memo, type ComponentProps } from "react"
import { ChunkLoadFailed } from "./chunk-load-failed.js"
import { deferredChunk, useDeferredChunk } from "./deferred-chunk.js"
import { DeferredOverlay as Overlay } from "./deferred-overlay.js"
import type PhoneModelSheetModule from "./phone-model-sheet.js"

const phoneModelSheet = deferredChunk("phone-model-sheet.load", () => import("./phone-model-sheet.js"))
export const loadPhoneModelSheet = phoneModelSheet.load

export const PhoneModelSheet = memo(function PhoneModelSheet(props: ComponentProps<typeof PhoneModelSheetModule>) {
  const state = useDeferredChunk(phoneModelSheet)
  if (state === "loading") return null
  if (state === "failed") {
    return createElement(Overlay, {
      label: "Select model",
      className: "overview-sheet",
      ...(props.host ? { host: props.host } : {}),
      onClose: props.onClose,
      children: createElement(ChunkLoadFailed, { message: "Model picker did not load.", autoFocus: true }),
    })
  }
  return createElement(state.default, props)
})

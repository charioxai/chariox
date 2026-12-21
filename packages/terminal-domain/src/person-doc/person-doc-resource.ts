// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The person document as windows read it: the resolved document of this client's copy, and which of its layout
// fields this client keeps to itself (the device-only layer). The copy itself (its entries, clock, per-kernel cursors and the layer's values)
// is kept by the person-doc client in its own store; this record is what Settings draws from the first render, and its revision is the
// copy's local sequence.
import type { ResolvedPersonDoc } from "@chariox/kernel-client/person-doc"

import { mergeValue } from "../data/merge.js"
import { defineResource, noParams } from "../data/resource.js"
import { isRecord, withoutSecretShapedFields } from "../data/sanitize.js"

export type { ResolvedPersonDoc }

export interface PersonDocRecord extends ResolvedPersonDoc {
  /** The paths of the layout fields kept on this client only (`layout.desktop.panelWidth`). */
  readonly deviceOnly: readonly string[]
}

export const personDocResource = defineResource<PersonDocRecord, undefined>({
  name: "person_doc", scope: "person", params: noParams, cache: "persist", maxBytes: 256 * 1024, schema: 1,
  revision: "client-copy", feed: "person_doc", owners: ["settings"],
  sanitize: value => {
    // A record from before the device-only layer was in it is not taken: the person-doc client puts a whole one when it starts.
    if (!isRecord(value)) return undefined
    const { themes, appearance, layout, deviceOnly } = value
    if (!isRecord(themes) || !isRecord(appearance) || !isRecord(appearance.overrides) || !isRecord(layout) || !Array.isArray(deviceOnly)) return undefined
    if (appearance.active !== undefined && typeof appearance.active !== "string") return undefined
    // Every theme is still stripped of secret-shaped fields; non-record entries are dropped, and only a theme's own `tokens` map key is kept (its contents are stripped too).
    const keptThemes = Object.fromEntries(Object.entries(themes).flatMap(([id, theme]) => {
      if (!isRecord(theme)) return []
      const clean = withoutSecretShapedFields(theme) as Record<string, unknown>
      return [[id, isRecord(theme.tokens) ? { ...clean, tokens: withoutSecretShapedFields(theme.tokens) } : clean]]
    }))
    return { themes: keptThemes, deviceOnly: deviceOnly.filter((path): path is string => typeof path === "string"), ...withoutSecretShapedFields({ appearance, layout }) } as unknown as PersonDocRecord
  },
  merge: mergeValue,
})

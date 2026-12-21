// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The layout section of this client's device kind in the person document: what the dock and the agents panel
// read, through the data layer's `person_doc` record (remembered before the first render, so they paint the person's choices in the first
// frame), and the one way they change it: a layout change the person-doc client writes as entries by "you" and shows at once.
import { clientStorageChoiceKey, personDocResource, type ClientStorage, type PersonDocDevice, type PersonLayoutChange } from "@chariox/terminal-domain"
import type { LayoutSection } from "@chariox/terminal-os-model"

import { useResource } from "./data/use-resource.js"
import { uiClientKind } from "./ui-actions/ui-client-kind.js"

export interface PersonLayout {
  readonly device: PersonDocDevice
  /** Null before this browser has ever read the person document: every choice is then the default. */
  readonly section: LayoutSection | null
  readonly change: (change: PersonLayoutChange) => void
}

export const deviceKindKey = clientStorageChoiceKey("chariox.os.v1.device-kind", ["phone", "desktop"])

/** Decided once per browser: a phone keeps its phone section across rotation or input changes; a tablet and a desktop use desktop. */
export const deviceKind = (view: Window | null, storage?: ClientStorage): PersonDocDevice => {
  const saved = storage?.read(deviceKindKey)
  if (saved) return saved
  if (!view) return "desktop"
  return uiClientKind(view) === "phone" ? "phone" : "desktop"
}

export function usePersonLayout(device: PersonDocDevice, change: (change: PersonLayoutChange) => void): PersonLayout {
  const view = useResource(personDocResource, null, undefined)
  return { device, section: view.state === "data" ? view.data.layout[device] : null, change }
}

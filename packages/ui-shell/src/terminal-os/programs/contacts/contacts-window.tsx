// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Standalone Contacts app window (rows 1145, 1482): the shared iOS Contacts view over the person's contacts, on any of their machines.
import { memo, useContext, useMemo } from "react"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import { deviceAreasResource, phoneStatusResource, type KernelContactsClient, type KernelId, type Navigator, type OutlineKernel } from "@chariox/terminal-domain"
import { pickConnectedContactsKernelId, useContactsData } from "../../data/use-contacts-client.js"
import { MachineServicesContext } from "../../data/use-machine-services.js"
import { useOptionalResource } from "../../data/use-resource.js"
import { OpenMessagesContext, OpenPhoneContext } from "../../pane-turn-info.js"
import { PlaceholderView } from "../program-window.js"
import { contactsProgramStyles } from "./contacts-styles.js"
import { ContactsView } from "./contacts-view.js"

warmHeadStyle("contacts-program", contactsProgramStyles)

export interface ContactsWindowProps {
  readonly navigator?: Pick<Navigator, "openViewLink"> & Partial<Pick<Navigator, "watchKernelResource">>
  readonly client?: KernelContactsClient
  readonly initial: KernelId | null
  readonly kernels: readonly OutlineKernel[]
  readonly initialImportPath?: string | null
  readonly onInitialImportHandled?: () => void
}

export const ContactsWindow = memo(function ContactsWindow({
  navigator,
  client: injectedClient,
  initial,
  kernels,
  initialImportPath,
  onInitialImportHandled,
}: ContactsWindowProps) {
  useHeadStyle("contacts-program", contactsProgramStyles)
  const data = useContactsData(navigator, initial, kernels, injectedClient)
  const servicesByKernel = useContext(MachineServicesContext)
  const areas = useOptionalResource(deviceAreasResource, data.kernelId, undefined)
  const livePhone = useOptionalResource(phoneStatusResource, data.kernelId, undefined)
  const openPhone = useContext(OpenPhoneContext)
  const openMessages = useContext(OpenMessagesContext)

  // A computer without a phone must never show "This phone's address book" (e.g. Ubuntu desktop shipping empty evolution-data-server).
  const advertised = data.kernelId && servicesByKernel ? servicesByKernel.get(data.kernelId) : undefined
  const modemAvailable = areas.state === "data" && areas.data.some(row => row.area === "modem" && row.availability.state === "available")
  const hasPhoneService = advertised?.phone
    ?? (livePhone.state === "data" ? livePhone.data.voice_capable : undefined)
    ?? (areas.state === "data" ? modemAvailable : undefined)
  const allowPhoneBookNotice = servicesByKernel === null && hasPhoneService === undefined
    ? true
    : hasPhoneService === true
  const viewData = useMemo(
    () => (allowPhoneBookNotice || data.book === null ? data : { ...data, book: null }),
    [allowPhoneBookNotice, data],
  )

  const connecting = Boolean(navigator?.openViewLink && pickConnectedContactsKernelId(initial, kernels))

  if (!data.client && !connecting && !data.unavailable && data.contacts.length === 0) {
    return (
      <div className="contacts-window" data-contacts-window>
        <PlaceholderView
          icon="people"
          title="Contacts"
          line="Connect a machine to view and manage your contacts."
          data-contacts-disconnected
        />
      </div>
    )
  }

  return (
    <div className="contacts-window" data-contacts-window>
      <ContactsView
        data={viewData}
        mode="standalone"
        initialImportPath={initialImportPath}
        onInitialImportHandled={onInitialImportHandled}
        onCall={openPhone && data.kernelId ? number => openPhone(data.kernelId!, number) : undefined}
        onMessage={openMessages && data.kernelId ? number => openMessages(data.kernelId!, undefined, number) : undefined}
      />
    </div>
  )
})

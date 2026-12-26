// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Standalone Contacts app window (rows 1145, 1482): the shared iOS Contacts view over the person's contacts, on any of their machines.
import { memo, useContext } from "react"
import { useHeadStyle, warmHeadStyle } from "../../head-style.js"
import type { KernelContactsClient, KernelId, Navigator, OutlineKernel } from "@chariox/terminal-domain"
import { pickConnectedContactsKernelId, useContactsData } from "../../data/use-contacts-client.js"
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
  const openPhone = useContext(OpenPhoneContext)
  const openMessages = useContext(OpenMessagesContext)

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
        data={data}
        mode="standalone"
        initialImportPath={initialImportPath}
        onInitialImportHandled={onInitialImportHandled}
        onCall={openPhone && data.kernelId ? number => openPhone(data.kernelId!, number) : undefined}
        onMessage={openMessages && data.kernelId ? number => openMessages(data.kernelId!, undefined, number) : undefined}
      />
    </div>
  )
})

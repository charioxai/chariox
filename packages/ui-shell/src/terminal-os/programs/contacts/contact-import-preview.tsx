// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useRef } from "react"
import { OpenArea } from "../../../design-system/OpenArea.js"
import { contactDisplayName, type ContactImportPreview } from "@chariox/terminal-domain/contacts"
import { formatDialNumber } from "@chariox/terminal-domain/phone"
import { useCompact } from "../../use-compact.js"
import { useFastTouchTap } from "../../use-fast-touch-tap.js"
import { ContactAvatar } from "./contact-avatar.js"

export const ContactImportPreviewView = memo(function ContactImportPreviewView({
  sourceLabel,
  preview,
  busy,
  onCancel,
  onConfirm,
}: {
  readonly sourceLabel: string
  readonly preview: ContactImportPreview
  readonly busy: boolean
  readonly onCancel: () => void
  readonly onConfirm: () => void
}) {
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(rootRef, compact, "button:not(:disabled)", ".contacts-detail-scroll")
  const actionableCount = preview.new_count + preview.merge_count
  return (
    <div ref={rootRef} className="contacts-root" data-contacts-import-preview>
      <header className="contacts-header">
        <div className="contacts-header-left">
          <OpenArea
            className="contacts-pill-btn"
            data-action="contacts-import-cancel"
            data-phone-page-back
            disabled={busy}
            onClick={onCancel}
          >
            Cancel
          </OpenArea>
        </div>
        <h2 className="contacts-header-title">Contacts</h2>
        <div className="contacts-header-right">
          <OpenArea
            className="contacts-pill-btn"
            data-action="contacts-import-confirm"
            data-primary="true"
            disabled={busy || actionableCount === 0}
            onClick={onConfirm}
          >
            Import ({actionableCount})
          </OpenArea>
        </div>
      </header>

      <div className="contacts-detail-scroll">
        <section className="contacts-card" aria-label="Import summary">
          <div className="contacts-card-row">
            <div className="contacts-card-field">
              <span className="contacts-card-label">source</span>
              <span className="contacts-card-value-plain">{sourceLabel}</span>
            </div>
          </div>
          <div className="contacts-import-summary" data-import-counts>
            <span className="contacts-import-badge">{preview.total_in_file} in file</span>
            <span className="contacts-import-badge" data-action="create">{preview.new_count} new</span>
            <span className="contacts-import-badge" data-action="merge">{preview.merge_count} merged</span>
            {preview.unchanged_count > 0 ? (
              <span className="contacts-import-badge">{preview.unchanged_count} unchanged</span>
            ) : null}
            {preview.skipped_count > 0 ? (
              <span className="contacts-import-badge">{preview.skipped_count} skipped</span>
            ) : null}
          </div>
        </section>

        <section className="contacts-card" aria-label="Contacts to import">
          {preview.items.length === 0 ? (
            <div className="contacts-card-row">
              <span className="contacts-row-sub">No valid contacts found in this vCard file.</span>
            </div>
          ) : (
            preview.items.map((item, index) => {
              const title = contactDisplayName({ name: item.name, phones: item.phones, emails: item.emails })
              const detail = [
                item.phones[0] && formatDialNumber(item.phones[0].number),
                item.emails[0]?.address,
                item.has_photo ? "Photo" : null,
              ].filter(Boolean).join(" · ")
              return (
                <div key={`${title}-${index}`} className="contacts-card-row" data-import-item-action={item.action}>
                  <ContactAvatar contact={{ name: item.name, phones: item.phones, emails: item.emails }} size="sm" />
                  <div className="contacts-row-body">
                    <span className="contacts-row-name">{title}</span>
                    <span className="contacts-row-sub">
                      {item.action === "merge" && item.existing_name
                        ? `Merges with ${item.existing_name}${detail ? ` · ${detail}` : ""}`
                        : detail || "No phone or email"}
                    </span>
                  </div>
                  <span className="contacts-import-badge" data-action={item.action}>
                    {item.action === "create" ? "New" : item.action === "merge" ? "Merge" : "Same"}
                  </span>
                </div>
              )
            })
          )}
        </section>
      </div>
    </div>
  )
})

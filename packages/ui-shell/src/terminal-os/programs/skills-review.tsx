// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The two panels that ask nothing of the catalog: what a staged change will do (confirmed here), and one skill's content.
import { memo } from "react"
import { providerLabel, type SkillCatalogView, type SkillLoadRecord } from "@chariox/terminal-domain"

import { ActionControl } from "../action-control.js"
import type { SkillDetailView, SkillReview } from "../data/use-skills.js"
import { formatLocaleShortTime } from "../locale-format.js"
import { useProviderRegistry } from "../use-provider-registry.js"
import { deliveryText, describeAction, loadedText } from "./skills-text.js"

const expiry = (expiresAtMs: number) => formatLocaleShortTime(expiresAtMs)

export const ReviewPanel = memo(function ReviewPanel({ review, busy, confirm, cancel }: { readonly review: SkillReview; readonly busy: boolean; readonly confirm: () => void; readonly cancel: () => void }) {
  const { mutation, preview } = review
  return <section className="skills-panel" aria-label="Review the change" data-skills-review>
    <ul className="skills-actions">{mutation.actions.map((action, index) => <li key={index}>{describeAction(action)}</li>)}</ul>
    {preview.affected.length ? <div className="skills-note">Touches {preview.affected.map(skill => `$${skill.name}`).join(", ")}</div> : null}
    {preview.review_receipt.sources.map(source => <div key={`${source.action_index}:${source.skill_id}`} className="skills-note">Source {source.source_revision ? `commit ${source.source_revision.slice(0, 12)}` : "as read now"} · digest {source.digest.slice(0, 12)}</div>)}
    <div className="skills-note">Confirm before {expiry(preview.review_receipt.expires_at_ms)}; after that the machine asks for a new review.</div>
    <span className="skills-form-actions">
      <ActionControl action="skills.review"><button type="button" className="button-inverted" disabled={busy} onClick={confirm}>Confirm</button></ActionControl>
      <ActionControl action="skills.review"><button type="button" className="button-secondary" onClick={cancel}>Cancel</button></ActionControl>
    </span>
  </section>
})

export const DetailPanel = memo(function DetailPanel({ detail, catalog, loads, close, importNative }: { readonly detail: SkillDetailView; readonly catalog: SkillCatalogView | null; readonly loads: readonly SkillLoadRecord[]; readonly close: () => void; readonly importNative: () => void }) {
  useProviderRegistry()
  if (detail.kind === "provider") {
    const { details } = detail
    const selection = details.entry.selection
    const label = selection.source === "native" ? providerLabel(selection.provider) : ""
    return <section className="skills-panel" aria-label={`${selection.name} from ${label}`} data-skills-detail>
      <div className="skills-detail-head"><strong>${selection.name}</strong><span className="skills-note">From {label}{details.provenance.locator ? ` · ${details.provenance.locator}` : ""}</span></div>
      <div className="skills-note">{details.entry.description}</div>
      {details.unavailable_reason ? <div className="skills-note">{details.unavailable_reason}</div> : null}
      {details.compatibility_notes.map(note => <div key={note} className="skills-note">{note}</div>)}
      {details.body !== null ? <pre className="skills-body">{details.body}</pre> : null}
      <ul className="skills-files" aria-label="Files">{details.files.map(file => <li key={file.path}>{file.path}<small>{file.bytes} B</small></li>)}</ul>
      <span className="skills-form-actions">
        <ActionControl action="skills.manage"><button type="button" className="button-inverted" disabled={details.body === null || !catalog} onClick={importNative}>Import into Chariox</button></ActionControl>
        <ActionControl action="skills.view"><button type="button" className="button-secondary" onClick={close}>Close</button></ActionControl>
      </span>
    </section>
  }
  const { skill } = detail.skill
  return <section className="skills-panel" aria-label={skill.name} data-skills-detail>
    <div className="skills-detail-head"><strong>${skill.name}</strong><span className="skills-note">{skill.scope.kind === "project" ? "Project" : "Chariox"} · {skill.provenance.kind}{skill.provenance.locator ? ` · ${skill.provenance.locator}` : ""}{skill.declared_version ? ` · ${skill.declared_version}` : ""}</span></div>
    <div className="skills-note">{skill.description}</div>
    <div className="skills-note">{deliveryText(detail.skill)} · {loadedText(detail.skill, loads)}</div>
    {skill.compatibility_notes.map(note => <div key={note} className="skills-note">{note}</div>)}
    <pre className="skills-body">{detail.body}</pre>
    <ul className="skills-files" aria-label="Files">{skill.files.map(file => <li key={file.path}>{file.path}<small>{file.bytes} B</small></li>)}</ul>
    <span className="skills-form-actions"><ActionControl action="skills.view"><button type="button" className="button-secondary" onClick={close}>Close</button></ActionControl></span>
  </section>
})

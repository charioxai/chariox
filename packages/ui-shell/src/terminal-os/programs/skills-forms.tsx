// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The forms that change the catalog: install or update from a source, import a public repository, import a provider's skill, make a package.
import { Checkbox } from "../../design-system/Checkbox.js"
import { TextField } from "../../design-system/TextField.js"
import { SelectField } from "../../design-system/SelectField.js"
import { TextAreaField } from "../../design-system/TextAreaField.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useState } from "react"
import type { RepositoryListing, SkillCatalogAction, SkillCatalogView, SkillCollisionAction, SkillInstallSource, SkillProjection, SkillScope, SkillSelection } from "@chariox/terminal-domain"

import { ActionControl } from "../action-control.js"
import { packageNameFor, updateSource } from "./skills-text.js"

type Stage = (scope: SkillScope, actions: SkillCatalogAction[]) => void
const sameScope = (left: SkillScope, right: SkillScope) => JSON.stringify(left) === JSON.stringify(right)

/** What the install form starts from: a new skill (maybe into a package), or an update of one installed skill from its recorded source. */
export type InstallPreset = { readonly kind: "install"; readonly packageId: string | null } | { readonly kind: "update"; readonly skill: SkillProjection }

function collisionAction(kind: string, value: string): SkillCollisionAction {
  return kind === "rename" ? { action: "rename", name: value } : kind === "replace" ? { action: "replace", skill_id: value } : { action: "reject" }
}

export const InstallForm = memo(function InstallForm({ catalog, scope, disabled, preset, stage }: { readonly catalog: SkillCatalogView; readonly scope: SkillScope; readonly disabled: boolean; readonly preset: InstallPreset; readonly stage: Stage }) {
  const recorded = preset.kind === "update" ? updateSource(preset.skill) : null
  const [sourceKind, setSourceKind] = useState<"folder" | "content" | "url">(recorded?.kind === "url" ? "url" : recorded?.kind === "folder" ? "folder" : preset.kind === "update" ? "content" : "folder")
  const [value, setValue] = useState(recorded?.kind === "url" ? recorded.url : recorded?.kind === "folder" ? recorded.path : "")
  const [collision, setCollision] = useState("reject")
  const [replacement, setReplacement] = useState("")
  const source = (): SkillInstallSource => sourceKind === "folder" ? { kind: "folder", path: value } : sourceKind === "url" ? { kind: "url", url: value, pinned_revision: null } : { kind: "content", skill_md: value }
  const packages = catalog.packages.filter(group => sameScope(group.scope, scope))
  const [packageId, setPackageId] = useState(preset.kind === "install" ? preset.packageId : null)
  return <form className="skills-form" aria-label={preset.kind === "update" ? "Update a skill" : "Install a skill"} onSubmit={event => {
    event.preventDefault()
    stage(scope, [preset.kind === "update"
      ? { action: "update", skill_id: preset.skill.skill.id, expected_digest: preset.skill.skill.digest, source: source() }
      : { action: "install", source: source(), collision: collisionAction(collision, replacement), package_id: packageId }])
  }}>
    <div className="skills-form-title">{preset.kind === "update" ? `Update ${preset.skill.skill.name}` : "Install a skill"}</div>
    <SelectField aria-label="Source" value={sourceKind} onChange={event => { setSourceKind(event.target.value as typeof sourceKind); setValue("") }}>
      <option value="folder">Folder on the machine</option><option value="url">Web address</option><option value="content">Pasted SKILL.md</option>
    </SelectField>
    {sourceKind === "content" ? <TextAreaField aria-label="SKILL.md" placeholder="Paste SKILL.md contents" required rows={4} spellCheck={false} value={value} onChange={event => setValue(event.target.value)} />
      : <TextField aria-label={sourceKind === "url" ? "Source URL" : "Absolute folder on the machine"} placeholder={sourceKind === "url" ? "https://example.com/SKILL.md" : "/path/to/skill-folder"} required value={value} onChange={event => setValue(event.target.value)} />}
    {preset.kind === "install" ? <>
      <SelectField aria-label="If the name is taken" value={collision} onChange={event => { setCollision(event.target.value); setReplacement("") }}>
        <option value="reject">Refuse a name that is taken</option><option value="rename">Install under another name</option><option value="replace">Replace the installed skill</option>
      </SelectField>
      {collision === "rename" ? <TextField aria-label="New name" placeholder="New skill name" required value={replacement} onChange={event => setReplacement(event.target.value)} /> : null}
      {collision === "replace" ? <SelectField aria-label="Installed skill to replace" required value={replacement} onChange={event => setReplacement(event.target.value)}>
        <option value="">Choose a skill</option>{catalog.skills.map(found => <option key={found.skill.id} value={found.skill.id}>{found.skill.name} · {found.skill.scope.kind === "project" ? "Project" : "Chariox"}</option>)}
      </SelectField> : null}
      <SelectField aria-label="Package" value={packageId ?? ""} onChange={event => setPackageId(event.target.value || null)}>
        <option value="">Ungrouped</option>{packages.map(group => <option key={group.id} value={group.id}>{group.name}</option>)}
      </SelectField>
    </> : null}
    <span className="skills-form-actions"><ActionControl action="skills.manage"><ActionButton kind="inverted" type="submit" disabled={disabled}>{preset.kind === "update" ? "Review update" : "Review install"}</ActionButton></ActionControl></span>
  </form>
})

export const RepositoryImport = memo(function RepositoryImport({ listing, disabled, find, clear, stage, scope }: { readonly listing: RepositoryListing | null; readonly disabled: boolean; readonly find: (url: string) => void; readonly clear: () => void; readonly stage: Stage; readonly scope: SkillScope }) {
  const [url, setUrl] = useState("")
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(new Set())
  const [name, setName] = useState("")
  const chosen = listing?.skills.filter(skill => !excluded.has(skill.path)) ?? []
  return <form className="skills-form" aria-label="Import a repository" onSubmit={event => {
    event.preventDefault()
    if (!listing) { setExcluded(new Set()); setName(""); find(url); return }
    const packageId = crypto.randomUUID()
    stage(scope, [
      { action: "create_package", package_id: packageId, name: name || packageNameFor(listing.locator) },
      ...chosen.map((skill): SkillCatalogAction => ({ action: "install", source: { kind: "repository", url: listing.url, revision: listing.revision, path: skill.path }, collision: { action: "reject" }, package_id: packageId })),
    ])
  }}>
    <div className="skills-form-title">Import a public repository</div>
    <TextField aria-label="Repository URL" required value={url} readOnly={listing !== null} placeholder="https://github.com/owner/skills" onChange={event => setUrl(event.target.value)} />
    {listing ? <>
      <div className="skills-note">{listing.locator} · commit {listing.revision.slice(0, 12)} · {listing.skills.length} skill(s). The install keeps this commit.</div>
      <TextField aria-label="Package name" value={name} placeholder={packageNameFor(listing.locator)} onChange={event => setName(event.target.value)} />
      <ul className="skills-checks" aria-label="Skills in this repository">{listing.skills.map(skill => <li key={skill.path}><label>
        <Checkbox checked={!excluded.has(skill.path)} onChange={event => setExcluded(previous => { const next = new Set(previous); if (event.target.checked) next.delete(skill.path); else next.add(skill.path); return next })} />
        <span>${skill.name}</span><small>{skill.path || "repository root"}</small><em>{skill.description}</em>
      </label></li>)}</ul>
      {listing.skipped.map(skip => <div key={skip.path} className="skills-note">Skipped {skip.path || "the repository root"}: {skip.reason}</div>)}
    </> : null}
    <span className="skills-form-actions">
      <ActionControl action="skills.manage"><ActionButton kind="inverted" type="submit" disabled={disabled || (listing !== null && chosen.length === 0)}>{listing ? "Review install" : "Find skills"}</ActionButton></ActionControl>
      {listing ? <ActionControl action="skills.manage"><ActionButton kind="secondary" onClick={clear}>Choose another repository</ActionButton></ActionControl> : null}
    </span>
  </form>
})

export const NativeImport = memo(function NativeImport({ selection, catalog, projectId, disabled, stage, done }: { readonly selection: Extract<SkillSelection, { source: "native" }>; readonly catalog: SkillCatalogView; readonly projectId: string | null; readonly disabled: boolean; readonly stage: Stage; readonly done: () => void }) {
  const [target, setTarget] = useState<"chariox" | "project">("chariox")
  const [collision, setCollision] = useState("reject")
  const [name, setName] = useState("")
  const current = catalog.native.some(entry => JSON.stringify(entry.selection) === JSON.stringify(selection))
  return <form className="skills-form" aria-label={`Import ${selection.name}`} onSubmit={event => {
    event.preventDefault()
    stage(target === "project" && projectId ? { kind: "project", project_id: projectId } : { kind: "chariox" }, [{ action: "install", source: { kind: "native", selection }, collision: collisionAction(collision, name), package_id: null }])
  }}>
    <div className="skills-form-title">Import ${selection.name}</div>
    <SelectField aria-label="Import into" value={target} onChange={event => setTarget(event.target.value as typeof target)}><option value="chariox">Chariox</option>{projectId ? <option value="project">This Project</option> : null}</SelectField>
    <SelectField aria-label="If the name is taken" value={collision} onChange={event => setCollision(event.target.value)}><option value="reject">Refuse a name that is taken</option><option value="rename">Install under another name</option><option value="replace">Replace the installed skill</option></SelectField>
    {collision !== "reject" ? <TextField aria-label={collision === "rename" ? "New name" : "Installed skill to replace"} placeholder={collision === "rename" ? "New skill name" : "Skill ID to replace"} required value={name} onChange={event => setName(event.target.value)} /> : null}
    <span className="skills-form-actions">
      <ActionControl action="skills.manage"><ActionButton kind="inverted" type="submit" disabled={disabled || !current}>Review import</ActionButton></ActionControl>
      <ActionControl action="skills.manage"><ActionButton kind="secondary" onClick={done}>Cancel</ActionButton></ActionControl>
    </span>
  </form>
})

export const PackageForm = memo(function PackageForm({ scope, disabled, stage }: { readonly scope: SkillScope; readonly disabled: boolean; readonly stage: Stage }) {
  const [name, setName] = useState("")
  return <form className="skills-form skills-inline" aria-label="Create a package" onSubmit={event => { event.preventDefault(); stage(scope, [{ action: "create_package", package_id: crypto.randomUUID(), name }]) }}>
    <TextField aria-label="Package name" required value={name} placeholder="New package" onChange={event => setName(event.target.value)} />
    <ActionControl action="skills.manage"><ActionButton kind="inverted" type="submit" disabled={disabled}>Create package</ActionButton></ActionControl>
  </form>
})

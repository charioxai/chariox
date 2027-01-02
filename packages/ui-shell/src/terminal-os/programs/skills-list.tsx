// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The rows of one scope: grouped by package, each with the state the kernel resolved and one menu of what can be done to it.
import { OpenArea } from "../../design-system/OpenArea.js"
import { SelectField } from "../../design-system/SelectField.js"
import { memo, useMemo } from "react"
import { skillGroups, providerLabel, type NativeSkillEntry, type SkillCatalogAction, type SkillCatalogView, type SkillProjection, type SkillScope, type SkillSelection, type SkillState } from "@chariox/terminal-domain"

import { ActionControl } from "../action-control.js"
import { ActionMenu, type MenuItem } from "./skills-menu.js"
import { stateLabel } from "./skills-text.js"
import { useProviderRegistry } from "../use-provider-registry.js"

type Stage = (scope: SkillScope, actions: SkillCatalogAction[]) => void
const states: readonly SkillState[] = ["auto", "manual", "off"]
type SkillGroup = ReturnType<typeof skillGroups>[number]
const stateChoice = (value: string): SkillState | null => states.find(state => state === value) ?? null
const sameSkillScope = (a: SkillScope, b: SkillScope): boolean =>
  a.kind === b.kind && (a.kind === "chariox" || (b.kind === "project" && a.project_id === b.project_id))

export interface SkillRowActions {
  readonly stage: Stage
  readonly inspect: (skillId: string) => void
  readonly update: (skill: SkillProjection) => void
  readonly updatePackage: (packageId: string) => void
  readonly disabled: boolean
}

/** A skill's own state; one that only follows its default shows that default as the selected choice and offers no second copy of it. */
const StateSelect = memo(function StateSelect({ label, value, inherited, set, disabled }: { readonly label: string; readonly value: SkillState; readonly inherited: boolean; readonly set: (state: SkillState | null) => void; readonly disabled: boolean }) {
  return <SelectField compact className={`skills-state${inherited ? " inherited" : ""}`} aria-label={label} value={inherited ? "inherit" : value} disabled={disabled} onChange={event => set(stateChoice(event.target.value))}>
    {states.map(state => inherited && state === value ? <option key={state} value="inherit">{stateLabel(state)}</option> : <option key={state} value={state}>{stateLabel(state)}</option>)}
    {!inherited ? <option value="inherit">Reset to inherited</option> : null}
  </SelectField>
})

/** The state a row shows in a list: the owner's own in the Chariox list, what the Project resolved in a Project's. */
const shownState = (projection: SkillProjection, scope: SkillScope): SkillState => scope.kind === "project" ? projection.effective_state : projection.skill.state_override ?? projection.skill.default_state

const plural = (count: number) => `${count} ${count === 1 ? "skill" : "skills"}`

const SkillRow = memo(function SkillRow({ projection, scope, other, actions }: { readonly projection: SkillProjection; readonly scope: SkillScope; readonly other: SkillScope | null; readonly actions: SkillRowActions }) {
  const { skill } = projection
  const inProject = scope.kind === "project"
  const ownScope = skill.scope.kind === scope.kind
  // A skill keeps its own choice; the Project's override exists only for a Chariox skill the Project inherits.
  const own = ownScope ? skill.state_override : projection.project_override
  // The Chariox list shows the owner's state; a Project's override of it is that Project's choice and shows in its own list.
  const shown = shownState(projection, scope)
  const editable = ownScope || inProject
  const change = (items: SkillCatalogAction[]) => actions.stage(scope, items)
  const ownItems: MenuItem[] = ownScope ? [
    { label: "Update", choose: () => actions.update(projection) },
    ...(other ? [{ label: other.kind === "project" ? "Move to Project" : "Move to Chariox", choose: () => change([{ action: "move", skill_id: skill.id, destination: other }]) }] : []),
    { label: "Remove", danger: true, choose: () => change([{ action: "remove", skill_id: skill.id }]) },
  ] : []
  return <li className="skills-row" data-skill-id={skill.id} data-skill-state={projection.effective_state}>
    <ActionControl action="skills.view"><OpenArea className="skills-row-main" onClick={event => {event.currentTarget.focus(); actions.inspect(skill.id)}}>
      <strong>${skill.name}</strong>
      <span className="skills-note">{skill.short_description ?? skill.description}</span>
    </OpenArea></ActionControl>
    {editable ? <StateSelect label={`State of ${skill.name}`} value={shown} inherited={own === null} disabled={actions.disabled}
      set={state => change([{ action: "set_state", skill_id: skill.id, state }])} /> : <span />}
    <ActionMenu label={`Actions for ${skill.name}`} disabled={actions.disabled} groups={[[{ label: "Details", choose: () => actions.inspect(skill.id) }, ...ownItems]]} />
  </li>
})

/** One header for a group: a package has the summary of its skills' states and its own menu; skills outside a package have a name only. */
const GroupHead = memo(function GroupHead({ group, scope, actions, own }: { readonly group: SkillGroup; readonly scope: SkillScope; readonly actions: SkillRowActions; /** The package belongs to this list, so it can be updated and removed here. */ readonly own: boolean }) {
  const title = <span className="skills-title"><strong>{group.name}</strong><span className="skills-count">{plural(group.members.length)}</span></span>
  if (!group.package) return <header className="skills-group-head">{title}<span /><span /></header>
  const packageId = group.package.id
  let firstState: SkillState | undefined
  let mixed = false
  for (const projection of group.members) {
    const state = shownState(projection, scope)
    if (firstState === undefined) firstState = state
    else if (state !== firstState) { mixed = true; break }
  }
  const summary = mixed ? "Mixed" : firstState !== undefined ? stateLabel(firstState) : ""
  const setAll = (state: SkillState | null, label: string): MenuItem => ({ label, choose: () => actions.stage(scope, [{ action: "set_package_state", package_id: packageId, state }]) })
  const remove = (removeSkills: boolean) => actions.stage(scope, [{ action: "remove_package", package_id: packageId, remove_skills: removeSkills }])
  return <header className="skills-group-head">{title}
    <span className="skills-state-text" data-skills-package-state={group.name}>{summary}</span>
    <ActionMenu label={`Actions for ${group.name}`} disabled={actions.disabled} groups={[
      [setAll("auto", "Set all to Auto"), setAll("manual", "Set all to Manual"), setAll("off", "Set all to Off"), setAll(null, "Reset all to inherited")],
      own ? [...(group.package.source_locator ? [{ label: "Update", choose: () => actions.updatePackage(packageId) }] : []), { label: "Remove package", choose: () => remove(false) }, { label: "Remove with skills", danger: true, choose: () => remove(true) }] : [],
    ]} />
  </header>
})

export const SkillList = memo(function SkillList({ catalog, scope, other, actions }: { readonly catalog: SkillCatalogView; readonly scope: SkillScope; /** The scope a skill here can move to, when there is one. */ readonly other: SkillScope | null; readonly actions: SkillRowActions }) {
  const scopeKind = scope.kind
  const scopeProjectId = scope.kind === "project" ? scope.project_id : null
  const groups = useMemo(() => {
    const target: SkillScope = scopeKind === "project" ? { kind: "project", project_id: scopeProjectId! } : { kind: "chariox" }
    const skills = catalog.skills.filter(projection => projection.skill.scope.kind === scopeKind)
    const packages = catalog.packages.filter(group => sameSkillScope(group.scope, target))
    return skillGroups(skills, packages).filter(group => group.members.length > 0 || group.package !== null)
  }, [catalog.skills, catalog.packages, scopeKind, scopeProjectId])
  if (groups.length === 0) return <div className="skills-empty" data-skills-empty>No skills here yet. Add one to start.</div>
  return <div className="skills-groups">{groups.map(group => <section key={group.id ?? "ungrouped"} className="skills-group" aria-label={group.name}>
    <GroupHead group={group} scope={scope} actions={actions} own />
    <ul>{group.members.map(projection => <SkillRow key={projection.skill.id} projection={projection} scope={scope} other={other} actions={actions} />)}</ul>
  </section>)}</div>
})

/** The Chariox skills a Project inherits, in their Chariox packages: each skill, or a whole package, can be set for this Project alone. */
export const InheritedList = memo(function InheritedList({ catalog, scope, actions }: { readonly catalog: SkillCatalogView; readonly scope: SkillScope; readonly actions: SkillRowActions }) {
  const groups = useMemo(() => {
    const inherited = catalog.skills.filter(projection => projection.skill.scope.kind === "chariox")
    if (inherited.length === 0) return null
    const packages = catalog.packages.filter(group => group.scope.kind === "chariox")
    return skillGroups(inherited, packages).filter(group => group.members.length > 0)
  }, [catalog.skills, catalog.packages])
  if (!groups) return null
  return <section className="skills-group" aria-label="From Chariox"><div className="skills-section-title">From Chariox</div>
    {groups.map(group => <div key={group.id ?? "ungrouped"} className="skills-group" aria-label={group.name}>
      <GroupHead group={group} scope={scope} actions={actions} own={false} />
      <ul>{group.members.map(projection => <SkillRow key={projection.skill.id} projection={projection} scope={scope} other={null} actions={actions} />)}</ul>
    </div>)}</section>
})

const exposureText = { confirmed: "Available", unverified: "Not verified", disabled: "Disabled" } as const

/** Every installed provider's own skills, one section per provider in the order the kernel lists them. */
export const ProviderList = memo(function ProviderList({ entries, inspect, importEntry }: { readonly entries: readonly NativeSkillEntry[]; readonly inspect: (selection: SkillSelection) => void; readonly importEntry: (selection: Extract<SkillSelection, { source: "native" }>) => void }) {
  useProviderRegistry()
  const grouped = useMemo(() => {
    const byProvider = new Map<string, { readonly entry: NativeSkillEntry; readonly selection: Extract<SkillSelection, { source: "native" }> }[]>()
    for (const entry of entries) {
      const selection = entry.selection
      if (selection.source !== "native") continue
      let list = byProvider.get(selection.provider)
      if (!list) { list = []; byProvider.set(selection.provider, list) }
      list.push({ entry, selection })
    }
    return [...byProvider.entries()]
  }, [entries])
  return <div className="skills-groups">{grouped.map(([provider, own]) => (
    <section key={provider} className="skills-group" aria-label={providerLabel(provider)} data-skills-provider={provider}>
      <header className="skills-group-head"><span className="skills-title"><strong>{providerLabel(provider)}</strong><span className="skills-count">{plural(own.length)}</span></span><span /><span /></header>
      <ul>{own.map(({ entry, selection }) => <NativeRow key={selection.entry_id} entry={entry} selection={selection} inspect={inspect} importEntry={importEntry} />)}</ul>
    </section>
  ))}</div>
})

const NativeRow = memo(function NativeRow({ entry, selection, inspect, importEntry }: { readonly entry: NativeSkillEntry; readonly selection: Extract<SkillSelection, { source: "native" }>; readonly inspect: (selection: SkillSelection) => void; readonly importEntry: (selection: Extract<SkillSelection, { source: "native" }>) => void }) {
  return <li className="skills-row" data-native-skill={selection.entry_id}>
    <ActionControl action="skills.view"><OpenArea className="skills-row-main" onClick={event => {event.currentTarget.focus(); inspect(selection)}}><strong>${selection.name}</strong><span className="skills-note">{entry.description}</span></OpenArea></ActionControl>
    <span className="skills-state-text">{exposureText[entry.exposure]}</span>
    <ActionMenu label={`Actions for ${selection.name}`} groups={[[{ label: "Details", choose: () => inspect(selection) }, { label: "Import to Chariox", choose: () => importEntry(selection) }]]} />
  </li>
})

// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useKeptTab } from "../use-kept-tab.js"
import { ServicePage } from "../service-inspector.js"
// The Skills program: the skills of one Project on one kernel, in the scopes the kernel keeps them (Chariox, this Project) and the provider's own.
// The kernel is the authority; every change is previewed by it, confirmed here and published at the catalog revision the person saw.
import { useRef, useState, memo, useSyncExternalStore } from "react"
import { agentsOfRoom, roomsOf, type KernelId, type Navigator, type SkillCatalogAction, type SkillCollisionAction, type SkillInstallSource, type SkillProjection, type SkillScope, type SkillSelection, type SkillState, type AgentSummary } from "@chariox/terminal-domain"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"
import type { ShellState } from "@chariox/terminal-os-model"

import { ActionButton } from "../../design-system/ActionButton.js"
import { ActionControl } from "../action-control.js"
import { useSkillLoads, useSkillsCatalog, useSkillsManagement, type SkillsTarget } from "../data/use-skills.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { useSettingsCommands } from "../ui-actions/settings-commands.js"
import { vaultStyles } from "./vault-styles.js"
import { openProgramRoom, programAgentId } from "./program-room.js"
import { Icon } from "../icon.js"
import { DelayedLoadingMark } from "./files/delayed-loading-mark.js"
import { InstallForm, NativeImport, PackageForm, RepositoryImport, type InstallPreset } from "./skills-forms.js"
import { InheritedList, ProviderList, SkillList, type SkillRowActions } from "./skills-list.js"
import { ActionMenu } from "./skills-menu.js"
import { DetailPanel, ReviewPanel } from "./skills-review.js"
import { skillsStyles } from "./skills-styles.js"

const skillsHeadStyles = `${vaultStyles}${skillsStyles}`
warmHeadStyle("skills-window", skillsHeadStyles)
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"
import { packageNameFor, updateSource } from "./skills-text.js"

const emptyAgents: readonly AgentSummary[] = []

type Tab = "chariox" | "project" | "providers"
const skillTabs: readonly Tab[] = ["chariox", "project", "providers"]
type Form = { readonly kind: "install" | "update"; readonly preset: InstallPreset } | { readonly kind: "repository" } | { readonly kind: "package" } | { readonly kind: "native"; readonly selection: Extract<SkillSelection, { source: "native" }> } | null

export const SkillsWindow = memo(function SkillsWindow({ navigator, shell, kernelId, title, current, cachedKind = "skills" }: { readonly navigator: Navigator; readonly shell: ShellState; readonly kernelId: KernelId; readonly title: string; /** The window is showing and focused: only then does it read. */ readonly current: boolean; readonly cachedKind?: "skills" | "settings" }) {
  useHeadStyle("skills-window", skillsHeadStyles)
  const compact = useCompact()
  const root = useRef<HTMLDivElement>(null)
  useFastTouchTap(root, compact && current, ".skills-tablist > .view-tab, .skills-row-main", cachedKind === "settings" ? ".settings-view" : ".skills-page")
  const kernelRooms = useSyncExternalStore(
    navigator.rooms.subscribe,
    () => roomsOf(navigator.rooms.get(), kernelId),
  )
  const roomId = openProgramRoom(shell, kernelId) ?? kernelRooms.rooms[0]?.id ?? null
  const roomAgents = useSyncExternalStore(
    navigator.agents.subscribe,
    () => (roomId ? agentsOfRoom(navigator.agents.get(), kernelId, roomId) : emptyAgents),
  )
  const projectId = kernelRooms.rooms.find(room => room.id === roomId)?.projectId ?? null
  // The agent the person selected in the Room; with none selected, the Room's first provider agent.
  const selectedId = programAgentId(shell, kernelId)
  const providerAgents = roomId ? roomAgents.filter(candidate => candidate.provider !== null) : []
  const agent = providerAgents.find(candidate => candidate.id === selectedId) ?? providerAgents[0] ?? null
  const target: SkillsTarget = { kernelId, projectId, agentId: agent?.id ?? null, sessionId: roomId }
  const { catalog, runtime, loadError, reload, retry } = useSkillsCatalog(navigator, target, current)
  const loads = useSkillLoads(navigator, target, current && catalog !== null)
  const management = useSkillsManagement(navigator, target, catalog, reload)
  const [chosen, setTab] = useKeptTab<Tab>("skills", skillTabs)
  const [form, setForm] = useState<Form>(null)
  // Every installed provider's own skills, whichever agent is focused; the tab exists while the kernel lists any.
  const hasProviders = (catalog?.native.length ?? 0) > 0
  const tab: Tab = chosen === "project" && !projectId ? "chariox" : chosen === "providers" && !hasProviders ? "chariox" : chosen
  const scope: SkillScope = tab === "project" && projectId ? { kind: "project", project_id: projectId } : { kind: "chariox" }
  const other: SkillScope | null = tab === "project" ? { kind: "chariox" } : projectId ? { kind: "project", project_id: projectId } : null
  // The form stays mounted under the review, so a refused or cancelled change leaves the person's draft to correct.
  const stage = management.stage
  const actions: SkillRowActions = {
    stage, disabled: management.busy || management.review !== null,
    inspect: skillId => { setForm(null); management.inspect(skillId) },
    updatePackage: management.updatePackage,
    update: (skill: SkillProjection) => { management.closeDetail(); setForm({ kind: "update", preset: { kind: "update", skill } }) },
  }
  const body = !catalog
    ? runtime === "missing"
      ? <div className="skills-empty" data-skills-unavailable>This machine has no Skills service. Update it to use skills.</div>
      : loadError
        ? <div className="skills-empty skills-load-error" role="alert" data-skills-load-error><span>Couldn’t load skills.</span><ActionButton kind="secondary" data-action="skills-retry" onClick={() => { void retry() }}>Try again</ActionButton></div>
        : <DelayedLoadingMark />
    : tab === "providers"
      ? <ProviderList entries={catalog.native} inspect={selection => { setForm(null); void management.inspectProvider(selection) }} importEntry={selection => { management.closeDetail(); setForm({ kind: "native", selection }) }} />
      : <>
        <SkillList catalog={catalog} scope={scope} other={other} actions={actions} />
        {tab === "project" ? <InheritedList catalog={catalog} scope={scope} actions={actions} /> : null}
      </>
  const tabs: readonly (readonly [Tab, string])[] = [["chariox", "Chariox"], ...(projectId ? [["project", "Project"] as const] : []), ...(hasProviders ? [["providers", "Providers"] as const] : [])]
  const open = (next: Form) => { management.closeDetail(); setForm(next) }
  const detailSelection = management.detail?.kind === "provider" ? management.detail.details.entry.selection : null
  const sameText = (a: string, b: string) => a.trim().toLowerCase() === b.trim().toLowerCase()
  useSettingsCommands(root, envelope => {
    const cmd = envelope.command
    if (cmd.kind === "skillsView") {
      envelope.handled = true
      if (cmd.tab) {
        if (cmd.tab === "project" && !projectId) { envelope.code = "project_unavailable"; envelope.message = "No Project is active for this machine."; return }
        if (cmd.tab === "providers" && !hasProviders) { envelope.code = "providers_unavailable"; envelope.message = "No provider skills are listed on this machine."; return }
        setTab(cmd.tab); setForm(null); management.closeDetail()
      }
      if (cmd.action === "close_detail") {
        management.closeDetail()
        envelope.detail = { tab: cmd.tab ?? tab, closed: true }
        return
      }
      if (cmd.action === "inspect" && cmd.skill) {
        if (!catalog) { envelope.code = "catalog_not_ready"; envelope.message = "The skills catalog has not loaded yet."; return }
        if (cmd.provider) {
          const native = catalog.native.find(entry => entry.selection.source === "native" && sameText(entry.selection.provider, cmd.provider!) && (entry.selection.entry_id === cmd.skill || sameText(entry.selection.name, cmd.skill!)))
          if (!native) { envelope.code = "skill_not_found"; envelope.message = `No provider skill "${cmd.skill}" for ${cmd.provider}.`; return }
          setForm(null)
          envelope.detail = { skill: native.selection.name, provider: cmd.provider }
          envelope.pending = management.inspectProvider(native.selection)
          return
        }
        const installed = catalog.skills.find(p => p.skill.id === cmd.skill || sameText(p.skill.name, cmd.skill!))
        if (installed) {
          setForm(null)
          envelope.detail = { skill: installed.skill.name, id: installed.skill.id }
          envelope.pending = management.inspect(installed.skill.id)
          return
        }
        const native = catalog.native.find(entry => entry.selection.source === "native" && (entry.selection.entry_id === cmd.skill || sameText(entry.selection.name, cmd.skill!)))
        if (native) {
          setForm(null)
          envelope.detail = { skill: native.selection.name }
          envelope.pending = management.inspectProvider(native.selection)
          return
        }
        envelope.code = "skill_not_found"; envelope.message = `No skill "${cmd.skill}" in the catalog.`; return
      }
      envelope.detail = { tab: cmd.tab ?? tab }
    } else if (cmd.kind === "skillsReview") {
      envelope.handled = true
      if (!management.review) { envelope.code = "no_review"; envelope.message = "No staged skill change is waiting for review."; return }
      if (cmd.action === "cancel") {
        management.cancelReview()
        envelope.detail = { action: "cancel" }
      } else {
        const started = form
        envelope.detail = { action: "confirm" }
        envelope.pending = management.confirm(() => setForm(now => now === started ? null : now))
      }
    } else if (cmd.kind === "skillsManage") {
      envelope.handled = true
      const raw = cmd.input
      const str = (key: string) => typeof raw[key] === "string" ? raw[key] as string : undefined
      const resolveScope = (): SkillScope => str("scope") === "project" && projectId ? { kind: "project", project_id: projectId } : str("scope") === "chariox" ? { kind: "chariox" } : scope
      const findSkill = (wanted: string) => catalog?.skills.find(p => p.skill.id === wanted || sameText(p.skill.name, wanted))
      const findPkg = (wanted: string) => catalog?.packages.find(p => p.id === wanted || sameText(p.name, wanted))
      const collisionOf = (): SkillCollisionAction => {
        const c = str("collision") ?? "reject"
        if (c === "rename") return { action: "rename", name: str("replacement") ?? "" }
        if (c === "replace") return { action: "replace", skill_id: str("replacement") ?? "" }
        return { action: "reject" }
      }
      const sourceOf = (fallback?: SkillProjection): SkillInstallSource | null => {
        const kind = str("source_kind"), value = str("source")
        if (kind === "folder" && value) return { kind: "folder", path: value }
        if (kind === "url" && value) return { kind: "url", url: value, pinned_revision: null }
        if (kind === "content" && value) return { kind: "content", skill_md: value }
        if (fallback) {
          const rec = updateSource(fallback)
          if (rec?.kind === "url") return { kind: "url", url: rec.url, pinned_revision: null }
          if (rec?.kind === "folder") return { kind: "folder", path: rec.path }
        }
        return null
      }
      if (cmd.action === "close_form") { setForm(null); envelope.detail = { closed: true }; return }
      if (cmd.action === "clear_repository") { management.clearRepository(); envelope.detail = { cleared: true }; return }
      if (cmd.action === "find_repository") {
        const url = str("url")
        if (!url) { envelope.code = "invalid_input"; envelope.message = "url is required for find_repository."; return }
        open({ kind: "repository" })
        envelope.detail = { url }
        envelope.pending = management.findRepository(url)
        return
      }
      if (!catalog) { envelope.code = "catalog_not_ready"; envelope.message = "The skills catalog has not loaded yet."; return }
      if (cmd.action === "open_form") {
        const which = str("form")
        if (which === "install") { open({ kind: "install", preset: { kind: "install", packageId: str("package") ?? null } }); envelope.detail = { form: "install" }; return }
        if (which === "repository") { open({ kind: "repository" }); envelope.detail = { form: "repository" }; return }
        if (which === "package") { open({ kind: "package" }); envelope.detail = { form: "package" }; return }
        if (which === "update") {
          const wanted = str("skill"), found = wanted ? findSkill(wanted) : undefined
          if (!found) { envelope.code = "skill_not_found"; envelope.message = `No installed skill "${wanted ?? ""}".`; return }
          open({ kind: "update", preset: { kind: "update", skill: found } }); envelope.detail = { form: "update", skill: found.skill.name }; return
        }
        if (which === "native") {
          const wanted = str("skill")
          const entry = wanted
            ? catalog.native.find(item => item.selection.source === "native" && (item.selection.entry_id === wanted || sameText(item.selection.name, wanted)))
            : detailSelection?.source === "native" ? { selection: detailSelection } : undefined
          if (!entry || entry.selection.source !== "native") { envelope.code = "skill_not_found"; envelope.message = `No provider skill "${wanted ?? ""}" to import.`; return }
          open({ kind: "native", selection: entry.selection }); envelope.detail = { form: "native", skill: entry.selection.name }; return
        }
        envelope.code = "invalid_input"; envelope.message = "form must be install, update, repository, package or native."; return
      }
      const targetScope = resolveScope()
      if (cmd.action === "install") {
        const src = sourceOf()
        if (!src) { envelope.code = "invalid_input"; envelope.message = "source_kind and source are required for install."; return }
        const pkg = str("package") ? findPkg(str("package")!)?.id ?? str("package")! : null
        envelope.detail = { action: "install", staged: true }
        envelope.pending = stage(targetScope, [{ action: "install", source: src, collision: collisionOf(), package_id: pkg }])
      } else if (cmd.action === "update") {
        const found = str("skill") ? findSkill(str("skill")!) : undefined
        if (!found) { envelope.code = "skill_not_found"; envelope.message = `No installed skill "${str("skill") ?? ""}".`; return }
        const src = sourceOf(found)
        if (!src) { envelope.code = "invalid_input"; envelope.message = "source_kind and source are required to update this skill."; return }
        envelope.detail = { action: "update", skill: found.skill.name, staged: true }
        envelope.pending = stage(found.skill.scope, [{ action: "update", skill_id: found.skill.id, expected_digest: found.skill.digest, source: src }])
      } else if (cmd.action === "remove") {
        const found = str("skill") ? findSkill(str("skill")!) : undefined
        if (!found) { envelope.code = "skill_not_found"; envelope.message = `No installed skill "${str("skill") ?? ""}".`; return }
        envelope.detail = { action: "remove", skill: found.skill.name, staged: true }
        envelope.pending = stage(found.skill.scope, [{ action: "remove", skill_id: found.skill.id }])
      } else if (cmd.action === "move") {
        const found = str("skill") ? findSkill(str("skill")!) : undefined
        if (!found) { envelope.code = "skill_not_found"; envelope.message = `No installed skill "${str("skill") ?? ""}".`; return }
        const dest: SkillScope | null = str("destination") === "chariox" ? { kind: "chariox" } : str("destination") === "project" && projectId ? { kind: "project", project_id: projectId } : other
        if (!dest) { envelope.code = "project_unavailable"; envelope.message = "No destination scope is available."; return }
        envelope.detail = { action: "move", skill: found.skill.name, destination: dest.kind, staged: true }
        envelope.pending = stage(found.skill.scope, [{ action: "move", skill_id: found.skill.id, destination: dest }])
      } else if (cmd.action === "set_state") {
        const found = str("skill") ? findSkill(str("skill")!) : undefined
        if (!found) { envelope.code = "skill_not_found"; envelope.message = `No installed skill "${str("skill") ?? ""}".`; return }
        const stateArg = str("state")
        const nextState: SkillState | null = stateArg === "inherit" ? null : (stateArg as SkillState)
        envelope.detail = { action: "set_state", skill: found.skill.name, state: stateArg, staged: true }
        envelope.pending = stage(targetScope, [{ action: "set_state", skill_id: found.skill.id, state: nextState }])
      } else if (cmd.action === "create_package") {
        const name = str("name")
        if (!name) { envelope.code = "invalid_input"; envelope.message = "name is required for create_package."; return }
        envelope.detail = { action: "create_package", name, staged: true }
        envelope.pending = stage(targetScope, [{ action: "create_package", package_id: crypto.randomUUID(), name }])
      } else if (cmd.action === "set_package_state") {
        const pkg = str("package") ? findPkg(str("package")!) : undefined
        if (!pkg) { envelope.code = "package_not_found"; envelope.message = `No package "${str("package") ?? ""}".`; return }
        const stateArg = str("state")
        const nextState: SkillState | null = stateArg === "inherit" ? null : (stateArg as SkillState)
        envelope.detail = { action: "set_package_state", package: pkg.name, state: stateArg, staged: true }
        envelope.pending = stage(targetScope, [{ action: "set_package_state", package_id: pkg.id, state: nextState }])
      } else if (cmd.action === "update_package") {
        const pkg = str("package") ? findPkg(str("package")!) : undefined
        if (!pkg) { envelope.code = "package_not_found"; envelope.message = `No package "${str("package") ?? ""}".`; return }
        envelope.detail = { action: "update_package", package: pkg.name, staged: true }
        envelope.pending = management.updatePackage(pkg.id)
      } else if (cmd.action === "remove_package") {
        const pkg = str("package") ? findPkg(str("package")!) : undefined
        if (!pkg) { envelope.code = "package_not_found"; envelope.message = `No package "${str("package") ?? ""}".`; return }
        const removeSkills = raw.remove_skills === true
        envelope.detail = { action: "remove_package", package: pkg.name, remove_skills: removeSkills, staged: true }
        envelope.pending = stage(pkg.scope, [{ action: "remove_package", package_id: pkg.id, remove_skills: removeSkills }])
      } else if (cmd.action === "import_repository") {
        const listing = management.repository
        if (!listing) { envelope.code = "repository_not_loaded"; envelope.message = "Run find_repository first before import_repository."; return }
        const excluded = new Set(Array.isArray(raw.excluded) ? (raw.excluded as unknown[]).filter((x): x is string => typeof x === "string") : [])
        const chosenSkills = listing.skills.filter(skill => !excluded.has(skill.path))
        if (chosenSkills.length === 0) { envelope.code = "invalid_input"; envelope.message = "No repository skills remain selected to import."; return }
        const packageId = crypto.randomUUID()
        const actionsList: SkillCatalogAction[] = [
          { action: "create_package", package_id: packageId, name: str("name") || packageNameFor(listing.locator) },
          ...chosenSkills.map((skill): SkillCatalogAction => ({ action: "install", source: { kind: "repository", url: listing.url, revision: listing.revision, path: skill.path }, collision: { action: "reject" }, package_id: packageId })),
        ]
        envelope.detail = { action: "import_repository", count: chosenSkills.length, staged: true }
        envelope.pending = stage(targetScope, actionsList)
      } else if (cmd.action === "import_native") {
        const wanted = str("skill"), provider = str("provider")
        const found = catalog.native.find(entry => entry.selection.source === "native" && (!provider || sameText(entry.selection.provider, provider)) && (!wanted || entry.selection.entry_id === wanted || sameText(entry.selection.name, wanted)))
        if (!found || found.selection.source !== "native") { envelope.code = "skill_not_found"; envelope.message = `No provider skill "${wanted ?? ""}" to import.`; return }
        envelope.detail = { action: "import_native", skill: found.selection.name, staged: true }
        envelope.pending = stage(targetScope, [{ action: "install", source: { kind: "native", selection: found.selection }, collision: collisionOf(), package_id: null }])
      } else {
        envelope.code = "invalid_input"; envelope.message = `Unknown skills.manage action "${cmd.action}".`
      }
    }
  })
  return <div ref={root} className="vault-design skills-design" data-skills-window data-skills-ready={catalog !== null} data-skills-tab={tab} {...cachedViewMarks(cachedKind, catalog !== null || runtime === "missing")} aria-label={title}>
    <div className="view-tabs">
      <div className="skills-tablist" role="tablist" aria-label="Skills">
        {tabs.map(([id, label]) => <ActionControl key={id} action="skills.view"><button type="button" role="tab" className="view-tab" aria-selected={tab === id} onClick={() => { setTab(id); setForm(null); management.closeDetail() }}>{label}</button></ActionControl>)}
      </div>
      {catalog && tab !== "providers" ? <span className="skills-tools">
        <ActionMenu label="Add" className="button-inverted button-compact skills-add" groups={[[
          { label: "Install a skill", choose: () => open({ kind: "install", preset: { kind: "install", packageId: null } }) },
          { label: "Import repository", choose: () => open({ kind: "repository" }) },
          { label: "New package", choose: () => open({ kind: "package" }) },
        ]]}><Icon name="plus" />Add</ActionMenu>
      </span> : null}
    </div>
    <div className="skills-page">
      {management.message ? <div className="skills-message" role="status" data-skills-message>{management.message}</div> : null}
      {form && <ServicePage label={{install:"Install a skill",update:"Update skill",repository:"Import repository",package:"New package",native:"Import provider skill"}[form.kind]} back={() => setForm(null)}>
      <div hidden={management.review !== null}>
        {catalog && form?.kind === "install" ? <InstallForm key="install" catalog={catalog} scope={scope} disabled={management.busy} preset={form.preset} stage={stage} /> : null}
        {catalog && form?.kind === "update" ? <InstallForm key={form.preset.kind === "update" ? form.preset.skill.skill.id : "update"} catalog={catalog} scope={scope} disabled={management.busy} preset={form.preset} stage={stage} /> : null}
        {catalog && form?.kind === "repository" ? <RepositoryImport listing={management.repository} disabled={management.busy} find={management.findRepository} clear={management.clearRepository} stage={stage} scope={scope} /> : null}
        {catalog && form?.kind === "package" ? <PackageForm scope={scope} disabled={management.busy} stage={stage} /> : null}
        {catalog && form?.kind === "native" ? <NativeImport selection={form.selection} catalog={catalog} projectId={projectId} disabled={management.busy} stage={stage} done={() => setForm(null)} /> : null}
      </div></ServicePage>}
      {management.review ? <ServicePage label="Review the change" back={management.cancelReview}><ReviewPanel review={management.review} busy={management.busy} confirm={() => { const started = form; void management.confirm(() => setForm(now => now === started ? null : now)) }} cancel={management.cancelReview} /></ServicePage> : null}
      {management.detail && !management.review && form === null ? <ServicePage label="Skill details" back={management.closeDetail}><DetailPanel detail={management.detail} catalog={catalog} loads={loads} close={management.closeDetail}
        importNative={() => { if (detailSelection?.source === "native") { management.closeDetail(); setForm({ kind: "native", selection: detailSelection }) } }} /></ServicePage> : null}
      {body}
    </div>
  </div>
})

// SPDX-License-Identifier: AGPL-3.0-only
import { ServicePage } from "../service-inspector.js"
// The Skills program: the skills of one Project on one kernel, in the scopes the kernel keeps them (Chariox, this Project) and the provider's own.
// The kernel is the authority; every change is previewed by it, confirmed here and published at the catalog revision the person saw.
import { memo, useRef, useState, useSyncExternalStore } from "react"
import { useHeadStyle, warmHeadStyle } from "../head-style.js"
import { agentsOfRoom, roomsOf, type AgentSummary, type KernelId, type Navigator, type SkillProjection, type SkillScope, type SkillSelection } from "@chariox/terminal-domain"
import type { ShellState } from "@chariox/terminal-os-model"

import { useSkillLoads, useSkillsCatalog, useSkillsManagement, type SkillsTarget } from "../data/use-skills.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { vaultStyles } from "./vault-styles.js"
import { openProgramRoom, programAgentId } from "./program-room.js"
import { Icon } from "../icon.js"
import { LoadingMark } from "../loading-mark.js"
import { InstallForm, NativeImport, PackageForm, RepositoryImport, type InstallPreset } from "./skills-forms.js"
import { InheritedList, ProviderList, SkillList, type SkillRowActions } from "./skills-list.js"
import { ActionMenu } from "./skills-menu.js"
import { DetailPanel, ReviewPanel } from "./skills-review.js"
import { skillsStyles } from "./skills-styles.js"

const skillsHeadStyles = `${vaultStyles}${skillsStyles}`
warmHeadStyle("skills-window", skillsHeadStyles)
import { cachedViewMarks } from "../../platform/os-view-cache-window.js"

const emptyAgents: readonly AgentSummary[] = []

type Tab = "chariox" | "project" | "providers"
type Form = { readonly kind: "install" | "update"; readonly preset: InstallPreset } | { readonly kind: "repository" } | { readonly kind: "package" } | { readonly kind: "native"; readonly selection: Extract<SkillSelection, { source: "native" }> } | null

export const SkillsWindow = memo(function SkillsWindow({ navigator, shell, kernelId, title, current, cachedKind = "skills" }: { readonly navigator: Navigator; readonly shell: ShellState; readonly kernelId: KernelId; readonly title: string; /** The window is showing and focused: only then does it read. */ readonly current: boolean; readonly cachedKind?: "skills" | "settings" }) {
  useHeadStyle("skills-window", skillsHeadStyles)
  const compact = useCompact()
  const rootRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(rootRef, compact && current, ".skills-tablist > .view-tab, .skills-row-main", cachedKind === "settings" ? ".settings-view" : ".skills-page")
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
  const { catalog, runtime, reload } = useSkillsCatalog(navigator, target, current)
  const loads = useSkillLoads(navigator, target, current && catalog !== null)
  const management = useSkillsManagement(navigator, target, catalog, reload)
  const [chosen, setTab] = useState<Tab>("chariox")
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
    ? runtime === "missing" ? <div className="skills-empty" data-skills-unavailable>This machine has no Skills service. Update it to use skills.</div> : <LoadingMark />
    : tab === "providers"
      ? <ProviderList entries={catalog.native} inspect={selection => { setForm(null); void management.inspectProvider(selection) }} importEntry={selection => { management.closeDetail(); setForm({ kind: "native", selection }) }} />
      : <>
        <SkillList catalog={catalog} scope={scope} other={other} actions={actions} />
        {tab === "project" ? <InheritedList catalog={catalog} scope={scope} actions={actions} /> : null}
      </>
  const tabs: readonly (readonly [Tab, string])[] = [["chariox", "Chariox"], ...(projectId ? [["project", "Project"] as const] : []), ...(hasProviders ? [["providers", "Providers"] as const] : [])]
  const open = (next: Form) => { management.closeDetail(); setForm(next) }
  const detailSelection = management.detail?.kind === "provider" ? management.detail.details.entry.selection : null
  return <div ref={rootRef} className="vault-design skills-design" data-skills-window data-skills-ready={catalog !== null} data-skills-tab={tab} {...cachedViewMarks(cachedKind, catalog !== null || runtime === "missing")} aria-label={title}>
    <div className="view-tabs">
      <div className="skills-tablist" role="tablist" aria-label="Skills">
        {tabs.map(([id, label]) => <button key={id} type="button" role="tab" className="view-tab" aria-selected={tab === id} onClick={() => { setTab(id); setForm(null); management.closeDetail() }}>{label}</button>)}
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

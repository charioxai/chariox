// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Generic UI extension slots for the Terminal OS shell.
// Composition roots contribute optional items without placing
// control-plane-specific code or vocabulary inside `terminal-os/`.
import type { ReactNode } from "react"
import type { Navigator, OutlineKernel, ProviderAccountsRegistry } from "@chariox/terminal-domain"
import type { SettingsSection } from "@chariox/terminal-os-model"
import type { MachinesFocus } from "./machines/machines-window.js"

export interface TopBarSlotContext {
  readonly compact: boolean
  readonly host: HTMLElement
  /** Keeps an auto-hidden desktop top bar revealed while a contributed menu is open. */
  readonly onMenuOpenChange: (open: boolean) => void
  readonly reportError: (source: string, error: unknown) => void
}

export interface TopBarExtensionItem {
  readonly id: string
  readonly order?: number
  readonly render: (context: TopBarSlotContext) => ReactNode
}

export interface SettingsSlotContext {
  /** All non-shared kernels listed for this person. */
  readonly kernels: readonly OutlineKernel[]
  /** Listed non-shared kernels in display order. */
  readonly orderedKernels: readonly OutlineKernel[]
  readonly selectedKernel: OutlineKernel | null
  readonly compact: boolean
  readonly now: number
  readonly accountRegistry: ProviderAccountsRegistry
  readonly reportError: (source: string, error: unknown) => void
}

export interface SettingsSectionContribution {
  readonly id: string
  readonly label: string
  readonly icon: string
  readonly order?: number
  readonly render: (context: SettingsSlotContext) => ReactNode
}

export interface SettingsSubsectionContribution {
  readonly targetSection: SettingsSection
  readonly id: string
  readonly placement?: "before-list" | "after-list"
  readonly order?: number
  /** Signals that this subsection provides an enrollment flow so an empty machine list opens on this section. */
  readonly providesEnrollment?: boolean
  readonly render: (context: SettingsSlotContext) => ReactNode
}

export interface SettingsExtensions {
  readonly sections?: readonly SettingsSectionContribution[]
  readonly subsections?: readonly SettingsSubsectionContribution[]
  /** Optional control rendered in Software Update for outdated machines (for example Cloud's Setup --upgrade dialog). */
  readonly renderOutdatedUpgrade?: ((kernel: OutlineKernel) => ReactNode) | undefined
}

export interface MachinesWindowSlotProps {
  readonly navigator: Navigator
  readonly outline: readonly OutlineKernel[]
  readonly notify: (message: string) => void
  readonly focus?: MachinesFocus | null
  readonly active?: boolean
  readonly accountRegistry: ProviderAccountsRegistry
}

export interface MachinesExtensions {
  /** Optional control-plane Machines window implementation contributed over the default OSS Machines tree. */
  readonly renderWindow?: (props: MachinesWindowSlotProps) => ReactNode
}

export interface ShellOverlayContext {
  readonly signedOut: boolean
  readonly compact: boolean
}

export interface ShellOverlayContribution {
  readonly id: string
  readonly order?: number
  readonly render: (context: ShellOverlayContext) => ReactNode
}

export interface TerminalOsExtensions {
  /** Controls rendered at the far right of the desktop top bar and phone Desk top bar. */
  readonly topBarRight?: readonly TopBarExtensionItem[]
  /** Optional extra sections and subsections inside Settings. */
  readonly settings?: SettingsExtensions
  /** Optional Machines window contribution. */
  readonly machines?: MachinesExtensions
  /** Optional shell-level overlays (such as a session sign-in prompt). */
  readonly shellOverlays?: readonly ShellOverlayContribution[]
}

export function sortedByOrder<T extends { readonly order?: number }>(items?: readonly T[]): readonly T[] {
  if (!items || items.length === 0) return []
  return [...items].sort((left, right) => (left.order ?? 0) - (right.order ?? 0))
}

export function sortedTopBarRightItems(extensions?: TerminalOsExtensions): readonly TopBarExtensionItem[] {
  return sortedByOrder(extensions?.topBarRight)
}

export function sortedSettingsSections(extensions?: SettingsExtensions): readonly SettingsSectionContribution[] {
  return sortedByOrder(extensions?.sections)
}

export function sortedSettingsSubsections(
  extensions: SettingsExtensions | undefined,
  targetSection: SettingsSection,
  placement: "before-list" | "after-list",
): readonly SettingsSubsectionContribution[] {
  const matching = extensions?.subsections?.filter(
    item => item.targetSection === targetSection && (item.placement ?? "after-list") === placement,
  )
  return sortedByOrder(matching)
}

export function hasContributedEnrollment(extensions?: TerminalOsExtensions): boolean {
  return Boolean(extensions?.settings?.subsections?.some(item => item.providesEnrollment))
}

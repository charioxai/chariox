// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Variant + Speed / Service Tier menu, shared by Room and New Room prompt footers.
import { MenuChoice } from "../design-system/MenuChoice.js"
import { memo, useMemo, useRef } from "react"
import { createPortal } from "react-dom"
import { formatServiceTierLabel, serviceTierChoices, type KernelLaunch, type ProfileChoice, type ProviderModelServiceTier } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { PhoneSheet } from "./phone-sheet.js"
import { submenuParents, useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import "./press-styles.js"

export const VariantChooser = memo(function VariantChooser({
  anchor,
  label = "Choose variant",
  launch,
  provider,
  accountProfile,
  model,
  workerKernelId,
  variants,
  selectedVariant,
  selectedServiceTier,
  supportsServiceTier = true,
  includeProviderDefault = false,
  busy = false,
  takeFocus = true,
  onClose,
  onChooseVariant,
  onChooseServiceTier,
  onPointerEnter,
  onPointerLeave,
}: {
  readonly anchor: HTMLElement
  readonly label?: string
  readonly launch: KernelLaunch
  readonly provider: string
  readonly accountProfile?: string
  readonly model: string
  readonly workerKernelId?: string
  readonly variants: readonly ProfileChoice[]
  readonly selectedVariant: string
  readonly selectedServiceTier: string
  readonly supportsServiceTier?: boolean
  readonly includeProviderDefault?: boolean
  readonly busy?: boolean
  readonly takeFocus?: boolean
  readonly onClose: () => void
  readonly onChooseVariant: (value: string) => void
  readonly onChooseServiceTier: (tierId: string) => void
  readonly onPointerEnter?: () => void
  readonly onPointerLeave?: (to: EventTarget | null) => void
}) {
  const panel = useRef<HTMLDivElement>(null)
  const activeCustomTier = selectedServiceTier && selectedServiceTier !== "standard" ? selectedServiceTier : ""
  const hasUnsupportedActiveTier = !supportsServiceTier && Boolean(selectedServiceTier)
  const serviceTiers = useMemo((): readonly ProviderModelServiceTier[] => {
    if (!supportsServiceTier) {
      return activeCustomTier
        ? [{ id: activeCustomTier, name: formatServiceTierLabel([], activeCustomTier), description: "This machine needs an update before speed tiers can be set" }]
        : []
    }
    const advertised = model ? serviceTierChoices(launch, { provider, accountProfile, model, workerKernelId }) : []
    if (activeCustomTier && !advertised.some(tier => tier.id === activeCustomTier)) {
      return [...advertised, { id: activeCustomTier, name: formatServiceTierLabel(advertised, activeCustomTier), description: "" }]
    }
    return advertised
  }, [supportsServiceTier, launch, provider, accountProfile, model, workerKernelId, activeCustomTier])
  const hasVariants = variants.length > 0
  const showProviderDefault = includeProviderDefault && supportsServiceTier
  const hasServiceTiers = (supportsServiceTier && (serviceTiers.length > 0 || Boolean(activeCustomTier) || (showProviderDefault && Boolean(model)))) || hasUnsupportedActiveTier
  const providerDefaultSelected = showProviderDefault && !selectedServiceTier
  const standardSelected = showProviderDefault ? selectedServiceTier === "standard" : !activeCustomTier && !hasUnsupportedActiveTier
  useChoiceMenu(anchor, panel, onClose, `${variants.length}:${serviceTiers.length}:${hasServiceTiers ? 1 : 0}`, anchor.closest(submenuParents) ? "beside" : "auto", takeFocus)
  const compact = useCompact()
  useFastTouchTap(panel, compact, ".agent-option-choice", ".provider-menu, .agent-option-choices")
  const host = anchor.closest<HTMLElement>(".provider-menu, .session-flyout-panel") ?? anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  const carried = Boolean(anchor.closest(".carry-panel, [data-carried-options]"))

  return createPortal(
    <div
      ref={panel}
      data-carried-options={carried ? true : undefined}
      className="provider-menu agent-option-submenu variant-chooser-menu"
      role="menu"
      tabIndex={-1}
      aria-label={label}
      onPointerEnter={onPointerEnter}
      onPointerLeave={onPointerLeave && (event => onPointerLeave(event.relatedTarget))}
    >
      <PhoneSheet back={onClose} opener={anchor} deferFocus={compact} />
      <div className="agent-option-choices">
        {!hasVariants && !hasServiceTiers ? <span>No options available</span> : null}
        {hasVariants ? (
          <div className="variant-chooser-section" role="group" aria-label="Reasoning">
            {hasServiceTiers ? <div className="choice-section-label">Reasoning</div> : null}
            {variants.map(choice => {
              const selected = choice.value === selectedVariant || choice.label === selectedVariant
              return (
                <ActionControl key={choice.value} action="agent.setting"><MenuChoice
                  data-value={choice.value}
                  role="menuitemradio"
                  aria-checked={selected}
                  data-tooltip={choice.label}
                  data-tooltip-overflow="span"
                  className={selected ? "selected" : undefined}
                  disabled={busy}
                  onClick={() => { onChooseVariant(choice.value); anchor.focus() }}
                >
                  <span>{choice.label}</span>
                </MenuChoice></ActionControl>
              )
            })}
          </div>
        ) : null}
        {hasServiceTiers ? (
          <div className={`variant-chooser-section${hasVariants ? " variant-chooser-section-divided" : ""}`} role="group" aria-label="Speed">
            <div className="choice-section-label">Speed</div>
            {showProviderDefault ? (
              <ActionControl action="agent.setting"><MenuChoice
                role="menuitemradio"
                aria-checked={providerDefaultSelected}
                data-service-tier=""
                data-value=""
                className={providerDefaultSelected ? "selected" : undefined}
                disabled={busy}
                onClick={() => { onChooseServiceTier(""); anchor.focus() }}
              >
                <span>Provider default</span>
              </MenuChoice></ActionControl>
            ) : null}
            <ActionControl action="agent.setting"><MenuChoice
              role="menuitemradio"
              aria-checked={standardSelected}
              data-service-tier="standard"
              data-value="standard"
              className={standardSelected ? "selected" : undefined}
              disabled={busy}
              onClick={() => { onChooseServiceTier("standard"); anchor.focus() }}
            >
              <span>Standard</span>
            </MenuChoice></ActionControl>
            {serviceTiers.map(tier => {
              const selected = selectedServiceTier === tier.id
              return (
                <ActionControl key={tier.id} action="agent.setting"><MenuChoice
                  role="menuitemradio"
                  aria-checked={selected}
                  data-service-tier={tier.id}
                  data-value={tier.id}
                  data-tooltip={tier.name}
                  data-tooltip-overflow="span"
                  className={selected ? "selected" : undefined}
                  disabled={busy || !supportsServiceTier}
                  onClick={() => { onChooseServiceTier(tier.id); anchor.focus() }}
                >
                  <Icon name="bolt" />
                  <span>{tier.name}</span>
                </MenuChoice></ActionControl>
              )
            })}
          </div>
        ) : null}
      </div>
    </div>,
    host,
  )
})

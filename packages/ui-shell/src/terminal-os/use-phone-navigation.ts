// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useLayoutEffect, useRef, useState } from "react"
import { flushSync } from "react-dom"
import { activeTabForFrame, tabsForFrame, type WindowFrame } from "@chariox/terminal-os-model"

const attributes = ["data-phone-service-menu", "data-phone-section", "data-machines-tab", "data-center-tab", "data-workflow-surface", "data-settings-section", "data-terminal-tab", "data-files-view-toggle", "data-files-tab", "data-tab-id"]
const selector = attributes.map(attr => `button[${attr}]`).join(",")
export type PhoneChoice = { attribute: string; value: string; id: string; tabId?: string; label: string; selected: boolean; open: () => void }
const serviceMarkers = "[data-phone-service-subtitle],button[data-phone-service-back],button[data-phone-service-forward],button[data-phone-service-action]"
/** An action a window hands to the shell's Window menu because it draws its own header (the Browser's Tabs and Reload). */
export type PhoneServiceAction = { label: string; disabled: boolean; run: () => void }
type ServiceNavigation = {subtitle?: string | undefined; back?: HTMLButtonElement | undefined; forward?: HTMLButtonElement | undefined; actions: PhoneServiceAction[]}

function activeSurface(node: Element) {
  const view = node.closest("[data-room-view]")
  return !view || (!view.hasAttribute("hidden") && view.classList.contains("view-focused"))
}
type Place = { tab: string; section?: string }
type Trail = { entries: Place[]; index: number; restoring?: Place }

function remember(trail: Trail, place: Place) {
  const previous = trail.entries[trail.index]
  if (previous?.tab === place.tab) {
    if (!place.section || previous.section === place.section) return
    if (!previous.section) { trail.entries[trail.index] = place; return }
  }
  trail.entries.splice(trail.index + 1, Infinity, place)
  trail.index++
}

const emptyService: ServiceNavigation = { actions: [] }
const emptyChoices: PhoneChoice[] = []
const emptyButtons: HTMLButtonElement[] = []
const MAX_CACHED_NAV_SNAPSHOTS = 24

interface NavSnapshot {
  readonly roomPanel: { button: HTMLButtonElement; label: string; expanded: boolean } | null
  readonly sections: PhoneChoice[]
  readonly buttons: HTMLButtonElement[]
  readonly windowActions: PhoneChoice[]
  readonly windowActionButtons: HTMLButtonElement[]
  readonly service: ServiceNavigation
  readonly serviceActionButtons: HTMLButtonElement[]
  readonly pageBack: HTMLButtonElement | null
}

const emptySnapshot: NavSnapshot = {
  roomPanel: null,
  sections: emptyChoices,
  buttons: emptyButtons,
  windowActions: emptyChoices,
  windowActionButtons: emptyButtons,
  service: emptyService,
  serviceActionButtons: emptyButtons,
  pageBack: null,
}

function readButtonLabel(button: HTMLButtonElement): string {
  const aria = button.getAttribute("aria-label")
  if (aria !== null) return aria
  let firstSpan: Element | null = null
  let needsQuery = false
  for (let child = button.firstElementChild; child; child = child.nextElementSibling) {
    if (child.localName === "span") {
      if (child.firstElementChild !== null) {
        needsQuery = true
        break
      }
      if (!firstSpan && !child.classList.contains("compact-item-initial")) {
        firstSpan = child
      }
    } else if (child.localName !== "svg") {
      needsQuery = true
      break
    }
  }
  if (needsQuery) {
    return button.querySelector("span:not(.compact-item-initial)")?.textContent ?? button.textContent ?? ""
  }
  return firstSpan?.textContent ?? button.textContent ?? ""
}

function findWindowElement(frameId: string | undefined): HTMLElement | undefined {
  if (!frameId) return undefined
  for (const node of document.querySelectorAll<HTMLElement>(".desktop [data-window-id]")) {
    if (node.dataset.windowId === frameId) return node
  }
  return undefined
}

/** Use each window's own section controls, including keyboard-initiated changes.
 * Replaying history clicks the current control for the same identity. */
export function usePhoneNavigation(frame: WindowFrame | undefined, onTab: (id: string, tab: string) => void) {
  const trails = useRef(new Map<string, Trail>())
  const frameId = frame?.id
  const tabId = frame && activeTabForFrame(frame).id
  const navKey = frameId && tabId ? `${frameId}\0${tabId}` : null
  const [snapshots, setSnapshots] = useState<ReadonlyMap<string, NavSnapshot>>(() => new Map())
  const snapshotsRef = useRef(snapshots)
  snapshotsRef.current = snapshots
  // Before the first picture: a window that brings its own controls (the Browser) puts them into the bar in its first picture too, and a
  // bar that folded its title away one picture later would push them aside.
  useLayoutEffect(() => {
    if (!navKey || !frameId || !tabId) return
    const source = findWindowElement(frameId)
    if (!source) {
      if (snapshotsRef.current.has(navKey)) {
        setSnapshots(previous => {
          if (!previous.has(navKey)) return previous
          const copy = new Map(previous)
          copy.delete(navKey)
          return copy
        })
      }
      return
    }
    const trail: Trail = trails.current.get(frameId) ?? {entries: [], index: -1}
    trails.current.set(frameId, trail)
    let lastSnap: NavSnapshot = snapshotsRef.current.get(navKey) ?? emptySnapshot
    let hasSubtitle = false
    const refresh = (watched = false) => {
      let subtitle: string | undefined
      const firstSubtitle = source.querySelector<HTMLElement>("[data-phone-service-subtitle]")
      hasSubtitle = firstSubtitle !== null
      if (firstSubtitle) {
        if (activeSurface(firstSubtitle)) {
          subtitle = firstSubtitle.textContent?.trim() || undefined
        } else {
          for (const el of source.querySelectorAll<HTMLElement>("[data-phone-service-subtitle]")) {
            if (activeSurface(el)) { subtitle = el.textContent?.trim() || undefined; break }
          }
        }
      }
      let serviceBack: HTMLButtonElement | undefined
      let serviceForward: HTMLButtonElement | undefined
      const actionButtons: HTMLButtonElement[] = []
      let roomPanel: NavSnapshot["roomPanel"] = null
      let nextPageBack: HTMLButtonElement | null = null
      const nextButtons: HTMLButtonElement[] = []
      const next: PhoneChoice[] = []
      const nextWindowActionButtons: HTMLButtonElement[] = []
      const nextWindowActions: PhoneChoice[] = []
      const allButtons = source.getElementsByTagName("button")
      for (let i = 0; i < allButtons.length; i++) {
        const button = allButtons[i]!
        // Opening a transient panel must never create a Back destination.
        if (button.hasAttribute("data-room-toggle") && activeSurface(button)) {
          roomPanel = { button, label: readButtonLabel(button), expanded: button.getAttribute("aria-expanded") === "true" }
          continue
        }
        if (!nextPageBack && button.hasAttribute("data-phone-page-back")) nextPageBack = button
        const isServiceAction = button.hasAttribute("data-phone-service-action")
        const isServiceBack = !serviceBack && button.hasAttribute("data-phone-service-back") && !button.disabled
        const isServiceForward = !serviceForward && button.hasAttribute("data-phone-service-forward") && !button.disabled
        const windowActionValue = button.getAttribute("data-phone-window-action")
        let choiceAttr: string | undefined
        for (let a = 0; a < attributes.length; a++) {
          const candidate = attributes[a]!
          if (button.hasAttribute(candidate)) { choiceAttr = candidate; break }
        }
        if (!isServiceAction && !isServiceBack && !isServiceForward && windowActionValue === null && choiceAttr === undefined) continue
        if (!activeSurface(button)) continue
        if (isServiceAction) actionButtons.push(button)
        if (isServiceBack) serviceBack = button
        if (isServiceForward) serviceForward = button
        if (windowActionValue !== null || choiceAttr !== undefined) {
          if (button.disabled || button.getAttribute("aria-disabled") === "true" || source.contains(button.closest("[inert]"))) continue
          if (choiceAttr !== undefined) {
            const value = button.getAttribute(choiceAttr)!
            nextButtons.push(button)
            next.push({
              attribute: choiceAttr,
              value,
              id: JSON.stringify([choiceAttr, value]),
              label: readButtonLabel(button),
              selected: button.getAttribute("aria-current") === "true" || button.getAttribute("aria-selected") === "true",
              open: () => button.click(),
            })
          }
          if (windowActionValue !== null) {
            nextWindowActionButtons.push(button)
            nextWindowActions.push({
              attribute: "data-phone-window-action",
              value: windowActionValue,
              id: JSON.stringify(["data-phone-window-action", windowActionValue]),
              label: button.getAttribute("aria-label") ?? button.textContent ?? windowActionValue,
              selected: button.getAttribute("aria-pressed") === "true",
              open: () => button.click(),
            })
          }
        }
      }
      const nextService: ServiceNavigation = {
        subtitle,
        back: serviceBack,
        forward: serviceForward,
        actions: actionButtons.map(button => ({ label: button.getAttribute("aria-label") ?? button.textContent ?? "", disabled: button.disabled, run: () => button.click() })),
      }
      const sameService = lastSnap.service.subtitle === nextService.subtitle
        && lastSnap.service.back === nextService.back
        && lastSnap.service.forward === nextService.forward
        && lastSnap.service.actions.length === nextService.actions.length
        && nextService.actions.every((action, index) => actionButtons[index] === lastSnap.serviceActionButtons[index] && action.label === lastSnap.service.actions[index]!.label && action.disabled === lastSnap.service.actions[index]!.disabled)
      const samePageBack = nextPageBack === lastSnap.pageBack
      const selected = next.find(choice => choice.selected && !lastSnap.sections.some(previous => previous.id === choice.id && previous.selected))
        ?? next.find(choice => choice.selected && choice.id === trail.entries[trail.index]?.section)
        ?? next.find(choice => choice.selected)
      const sameSections = next.length === lastSnap.sections.length && next.every((choice, index) => {
        const previous = lastSnap.sections[index]!
        return nextButtons[index] === lastSnap.buttons[index] && previous.id === choice.id && previous.label === choice.label && previous.selected === choice.selected && previous.attribute === choice.attribute && previous.value === choice.value
      })
      const sameWindowActions = lastSnap.windowActions.length === nextWindowActions.length
        && nextWindowActions.every((action, index) =>
          nextWindowActionButtons[index] === lastSnap.windowActionButtons[index]
          && action.id === lastSnap.windowActions[index]!.id
          && action.label === lastSnap.windowActions[index]!.label
          && action.selected === lastSnap.windowActions[index]!.selected)
      const pending = trail.restoring
      if (pending?.tab === tabId && pending.section && pending.section !== selected?.id) {
        const target = next.find(choice => choice.id === pending.section)
        if (target) { delete trail.restoring; target.open() }
        else if (next.length) { delete trail.restoring; trail.entries[trail.index] = {tab: tabId, section: selected?.id} }
      } else {
        delete trail.restoring
        remember(trail, {tab: tabId, section: selected?.id})
      }
      const samePanel = roomPanel?.button === lastSnap.roomPanel?.button && roomPanel?.label === lastSnap.roomPanel?.label && roomPanel?.expanded === lastSnap.roomPanel?.expanded
      if (!samePanel || !sameSections || !sameWindowActions || !sameService || !samePageBack) {
        const resolvedService = sameService
          ? lastSnap.service
          : (nextService.subtitle === undefined && !nextService.back && !nextService.forward && nextService.actions.length === 0 ? emptyService : nextService)
        const updated: NavSnapshot = {
          roomPanel,
          sections: sameSections ? lastSnap.sections : (next.length === 0 ? emptyChoices : next),
          buttons: sameSections ? lastSnap.buttons : (nextButtons.length === 0 ? emptyButtons : nextButtons),
          windowActions: sameWindowActions ? lastSnap.windowActions : (nextWindowActions.length === 0 ? emptyChoices : nextWindowActions),
          windowActionButtons: sameWindowActions ? lastSnap.windowActionButtons : (nextWindowActionButtons.length === 0 ? emptyButtons : nextWindowActionButtons),
          service: resolvedService,
          serviceActionButtons: sameService ? lastSnap.serviceActionButtons : (actionButtons.length === 0 ? emptyButtons : actionButtons),
          pageBack: nextPageBack,
        }
        const folds = (lastSnap.service.actions.length > 0) !== (updated.service.actions.length > 0)
        lastSnap = updated
        const keep = () => setSnapshots(previous => {
          const copy = new Map(previous)
          copy.delete(navKey)
          copy.set(navKey, updated)
          if (copy.size > MAX_CACHED_NAV_SNAPSHOTS) {
            const oldest = copy.keys().next().value
            if (oldest !== undefined) copy.delete(oldest)
          }
          return copy
        })
        if (watched && folds) flushSync(keep)
        else keep()
      }
    }
    refresh()
    const watch = selector + ",button[data-room-toggle],button[data-phone-page-back],button[data-phone-window-action]," + serviceMarkers
    const matches = (node: Node): boolean => {
      if (node.nodeType !== 1) return false
      const element = node as Element
      if (element.localName === "button") {
        if (element.matches(watch)) return true
      } else if (element.hasAttribute("data-phone-service-subtitle")) {
        return true
      }
      if (element.firstElementChild === null) return false
      if (element.getElementsByTagName("button").length > 0) return element.querySelector(watch) !== null
      return element.querySelector("[data-phone-service-subtitle]") !== null
    }
    const listMatches = (list: NodeList): boolean => {
      for (let i = 0; i < list.length; i++) if (matches(list[i]!)) return true
      return false
    }
    const observer = new source.ownerDocument.defaultView!.MutationObserver(changes => {
      for (const change of changes) {
        const target = change.target.nodeType === 1 ? change.target as Element : change.target.parentElement
        if (change.type === "attributes") {
          if (!target) continue
          const hit = target.localName === "button"
            ? target.matches(watch) || target.hasAttribute("data-room-view")
            : target.hasAttribute("data-phone-service-subtitle") || target.hasAttribute("data-room-view")
          if (hit) { refresh(true); return }
          continue
        }
        if (change.type === "characterData") {
          if (hasSubtitle && target?.closest("[data-phone-service-subtitle]")) { refresh(true); return }
          continue
        }
        if ((hasSubtitle && target?.closest("[data-phone-service-subtitle]")) || listMatches(change.addedNodes) || listMatches(change.removedNodes)) {
          refresh(true); return
        }
      }
    })
    observer.observe(source, { attributes: true, attributeFilter: ["aria-expanded", "aria-current", "aria-selected", "aria-pressed", "disabled", "aria-disabled", "aria-label", "data-phone-section", "data-phone-window-action", "class", "hidden"], childList: true, characterData: true, subtree: true })
    return () => observer.disconnect()
  }, [navKey, frameId, tabId])
  const current = navKey ? (snapshots.get(navKey) ?? emptySnapshot) : emptySnapshot
  const sections = current.sections
  const windowActions = current.windowActions
  const pageBack = current.pageBack?.isConnected ? current.pageBack : null
  const serviceBack = current.service.back?.isConnected ? current.service.back : undefined
  const serviceForward = current.service.forward?.isConnected ? current.service.forward : undefined
  const tabs: PhoneChoice[] = frame && tabsForFrame(frame).length > 1 ? tabsForFrame(frame).map(tab => ({
    attribute: "window-tab", value: tab.id, id: JSON.stringify([tab.id]), tabId: tab.id, label: String(tab.title ?? tab.id), selected: tab.id === activeTabForFrame(frame).id, open: () => onTab(frame.id, tab.id),
  })) : []
  const choices = tabs.length === 0 ? sections : [...tabs, ...sections]
  const adjacent = (direction: number) => {
    const trail = frame && trails.current.get(frame.id)
    if (!frame || !trail) return
    for (let index = trail.index + direction; index >= 0 && index < trail.entries.length; index += direction) {
      const place = trail.entries[index]!
      if (place.tab !== tabId) {
        if (!tabsForFrame(frame).some(tab => tab.id === place.tab)) continue
        return () => { trail.index = index; trail.restoring = place; onTab(frame.id, place.tab) }
      }
      const section = sections.find(choice => choice.id === place.section)
      if (section && !section.selected) return () => { trail.index = index; section.open() }
    }
  }
  return { choices, roomPanel: current.roomPanel, windowActions, pageBack, serviceBack, actions: current.service.actions, subtitle: current.service.subtitle, back: serviceBack ? () => serviceBack.click() : adjacent(-1), forward: serviceForward ? () => serviceForward.click() : adjacent(1) }
}

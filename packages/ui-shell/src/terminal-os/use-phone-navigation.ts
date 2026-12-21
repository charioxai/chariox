// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useRef, useState } from "react"
import { activeTabForFrame, tabsForFrame, type WindowFrame } from "@chariox/terminal-os-model"

const attributes = ["data-phone-service-menu", "data-phone-section", "data-machines-tab", "data-center-tab", "data-room-panel", "data-room-agent", "data-room-action", "data-settings-section", "data-terminal-tab", "data-files-view-toggle", "data-files-tab", "data-tab-id"]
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

function readButtonLabel(button: HTMLButtonElement): string {
  const aria = button.getAttribute("aria-label")
  if (aria !== null) return aria
  let firstSpan: Element | null = null
  let needsQuery = false
  for (let child = button.firstElementChild; child; child = child.nextElementSibling) {
    if (child.localName === "span") {
      if (child.classList.contains("room-agent-primary") || child.firstElementChild !== null) {
        needsQuery = true
        break
      }
      if (!firstSpan && !child.classList.contains("compact-item-initial") && !child.classList.contains("room-agent-content")) {
        firstSpan = child
      }
    } else if (child.localName !== "svg") {
      needsQuery = true
      break
    }
  }
  if (needsQuery) {
    return button.querySelector(".room-agent-primary strong, span:not(.compact-item-initial):not(.room-agent-content)")?.textContent ?? button.textContent ?? ""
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
  const [sections, setSections] = useState<PhoneChoice[]>([])
  const [windowActions, setWindowActions] = useState<PhoneChoice[]>([])
  const [service, setService] = useState<ServiceNavigation>(emptyService)
  const [pageBack, setPageBack] = useState<HTMLButtonElement | null>(null)
  useEffect(() => {
    const source = findWindowElement(frameId)
    if (!source || !frameId || !tabId) {
      setSections(previous => previous.length === 0 ? previous : [])
      setWindowActions(previous => previous.length === 0 ? previous : [])
      setPageBack(previous => previous === null ? previous : null)
      setService(previous => previous.subtitle === undefined && !previous.back && !previous.forward && previous.actions.length === 0 ? previous : emptyService)
      return
    }
    const trail: Trail = trails.current.get(frameId) ?? {entries: [], index: -1}
    trails.current.set(frameId, trail)
    let last: PhoneChoice[] = []
    let lastButtons: HTMLButtonElement[] = []
    let lastService: ServiceNavigation = emptyService
    let lastActionButtons: HTMLButtonElement[] = []
    let lastPageBack: HTMLButtonElement | null = null
    let lastWindowActions: PhoneChoice[] = []
    let lastWindowActionButtons: HTMLButtonElement[] = []
    let hasSubtitle = false
    let synced = false
    const refresh = () => {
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
      let nextPageBack: HTMLButtonElement | null = null
      const nextButtons: HTMLButtonElement[] = []
      const next: PhoneChoice[] = []
      const nextWindowActionButtons: HTMLButtonElement[] = []
      const nextWindowActions: PhoneChoice[] = []
      const allButtons = source.getElementsByTagName("button")
      for (let i = 0; i < allButtons.length; i++) {
        const button = allButtons[i]!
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
      const sameService = lastService.subtitle === nextService.subtitle
        && lastService.back === nextService.back
        && lastService.forward === nextService.forward
        && lastService.actions.length === nextService.actions.length
        && nextService.actions.every((action, index) => actionButtons[index] === lastActionButtons[index] && action.label === lastService.actions[index]!.label && action.disabled === lastService.actions[index]!.disabled)
      if (!synced || !sameService) {
        lastService = nextService
        lastActionButtons = actionButtons
        setService(previous =>
          previous.subtitle === nextService.subtitle
          && previous.back === nextService.back
          && previous.forward === nextService.forward
          && previous.actions.length === 0
          && nextService.actions.length === 0
            ? previous
            : nextService,
        )
      }
      if (!synced || nextPageBack !== lastPageBack) {
        lastPageBack = nextPageBack
        setPageBack(nextPageBack)
      }
      const selected = next.find(choice => choice.selected && !last.some(previous => previous.id === choice.id && previous.selected))
        ?? next.find(choice => choice.selected && choice.id === trail.entries[trail.index]?.section)
        ?? next.find(choice => choice.selected)
      const sameSections = next.length === last.length && next.every((choice, index) => {
        const previous = last[index]!
        return nextButtons[index] === lastButtons[index] && previous.id === choice.id && previous.label === choice.label && previous.selected === choice.selected && previous.attribute === choice.attribute && previous.value === choice.value
      })
      last = next
      lastButtons = nextButtons
      const pending = trail.restoring
      if (pending?.tab === tabId && pending.section && pending.section !== selected?.id) {
        const target = next.find(choice => choice.id === pending.section)
        if (target) { delete trail.restoring; target.open() }
        else if (next.length) { delete trail.restoring; trail.entries[trail.index] = {tab: tabId, section: selected?.id} }
      } else {
        delete trail.restoring
        remember(trail, {tab: tabId, section: selected?.id})
      }
      if (!synced || !sameSections) {
        setSections(previous => previous.length === 0 && next.length === 0 ? previous : next)
      }
      const sameWindowActions = lastWindowActions.length === nextWindowActions.length
        && nextWindowActions.every((action, index) =>
          nextWindowActionButtons[index] === lastWindowActionButtons[index]
          && action.id === lastWindowActions[index]!.id
          && action.label === lastWindowActions[index]!.label
          && action.selected === lastWindowActions[index]!.selected)
      if (!synced || !sameWindowActions) {
        lastWindowActions = nextWindowActions
        lastWindowActionButtons = nextWindowActionButtons
        setWindowActions(previous => previous.length === 0 && nextWindowActions.length === 0 ? previous : nextWindowActions)
      }
      synced = true
    }
    refresh()
    const watch = selector + ",button[data-phone-page-back],button[data-phone-window-action]," + serviceMarkers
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
          if (hit) { refresh(); return }
          continue
        }
        if (change.type === "characterData") {
          if (hasSubtitle && target?.closest("[data-phone-service-subtitle]")) { refresh(); return }
          continue
        }
        if ((hasSubtitle && target?.closest("[data-phone-service-subtitle]")) || listMatches(change.addedNodes) || listMatches(change.removedNodes)) {
          refresh(); return
        }
      }
    })
    observer.observe(source, { attributes: true, attributeFilter: ["aria-current", "aria-selected", "aria-pressed", "disabled", "aria-disabled", "aria-label", "data-phone-section", "data-phone-window-action", "class", "hidden"], childList: true, characterData: true, subtree: true })
    return () => observer.disconnect()
  }, [frameId, tabId])
  const tabs: PhoneChoice[] = frame && tabsForFrame(frame).length > 1 ? tabsForFrame(frame).map(tab => ({
    attribute: "window-tab", value: tab.id, id: JSON.stringify([tab.id]), tabId: tab.id, label: String(tab.title ?? tab.id), selected: tab.id === activeTabForFrame(frame).id, open: () => onTab(frame.id, tab.id),
  })) : []
  const choices = [...tabs, ...sections]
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
  return { choices, windowActions, pageBack, serviceBack: service.back, actions: service.actions, subtitle: service.subtitle, back: service.back ? () => service.back!.click() : adjacent(-1), forward: service.forward ? () => service.forward!.click() : adjacent(1) }
}

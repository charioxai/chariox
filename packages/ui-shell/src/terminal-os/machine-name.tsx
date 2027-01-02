// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Keeps a disambiguating machine ending (a system code like " (53AB)" or the trailing part that separates
// two machines sharing a prefix) intact when space is tight, putting the ellipsis on the shared prefix.
import { useLayoutEffect, useRef, type HTMLAttributes } from "react"
import { syncPromptHost } from "./fit-name.js"

const DISAMBIGUATOR = /^(.+?)( \([A-Z0-9]{4,}\))$/
const SEPARATOR = /[\s\-_./(]/
const MAX_PEER_SUFFIX = 16

function peerDistinguishingSuffix(name: string, peers?: readonly string[]): { readonly base: string; readonly suffix: string } | null {
  if (!peers || peers.length < 2) return null
  let shared = 0
  for (const other of peers) {
    if (other === name) continue
    const limit = Math.min(name.length, other.length)
    let index = 0
    while (index < limit && name[index] === other[index]) index += 1
    if (index > shared) shared = index
  }
  if (shared < 3) return null
  // Step back to a separator boundary so we never split inside a word or bracketed label.
  let cut = shared
  if (cut < name.length && !SEPARATOR.test(name[cut]!)) {
    while (cut > 0 && !SEPARATOR.test(name[cut - 1]!)) cut -= 1
    if (cut > 0 && SEPARATOR.test(name[cut - 1]!)) cut -= 1
  }
  // If we landed on an opening "(" preceded by a space, keep the space with the suffix.
  if (cut > 0 && name[cut] === "(" && name[cut - 1] === " ") cut -= 1
  const base = name.slice(0, cut).trimEnd()
  const suffix = name.slice(base.length)
  if (base.length < 3 || suffix.trim().length < 1 || suffix.length > MAX_PEER_SUFFIX) return null
  return { base, suffix }
}

export function splitMachineName(name: string, peers?: readonly string[]): { readonly base: string; readonly suffix: string | null } {
  const match = DISAMBIGUATOR.exec(name)
  if (match) return { base: match[1]!, suffix: match[2]! }
  const peerSplit = peerDistinguishingSuffix(name, peers)
  return peerSplit ?? { base: name, suffix: null }
}

function SplitMachineName({ base, suffix, className, ...rest }: { readonly base: string; readonly suffix: string; readonly className?: string } & Omit<HTMLAttributes<HTMLSpanElement>, "children">) {
  const splitRef = useRef<HTMLSpanElement>(null)
  useLayoutEffect(() => {
    const split = splitRef.current
    if (!split) return
    const baseEl = split.querySelector<HTMLElement>(".machine-name-base")
    const host = split.closest<HTMLElement>(".phone-controls, .phone-bar, .system-bar, .prompt-settings, .prompt-bar") ?? split.parentElement
    if (!baseEl || !host) return
    let syncing = false
    const sync = () => {
      if (syncing) return
      syncing = true
      try {
        const collapsed = split.closest<HTMLElement>(".prompt-settings-collapsed")
        if (collapsed && syncPromptHost(collapsed)) return
        const wasHidden = split.dataset.suffixOnly === "true"
        if (wasHidden) delete split.dataset.suffixOnly
        const splitBox = split.getBoundingClientRect()
        const baseBox = baseEl.getBoundingClientRect()
        if (splitBox.width <= 0 || splitBox.height <= 0 || baseBox.height <= 0) {
          if (wasHidden) split.dataset.suffixOnly = "true"
          return
        }
        if (baseBox.top >= splitBox.bottom - 1) {
          split.dataset.suffixOnly = "true"
        }
      } finally {
        syncing = false
      }
    }
    sync()
    const view = split.ownerDocument.defaultView
    const Resize = view?.ResizeObserver
    const Mutation = view?.MutationObserver
    const observed = new Set<Element>()
    const resizeObserver = typeof Resize === "function" ? new Resize(sync) : null
    const observe = (el: Element) => {
      if (!resizeObserver || observed.has(el)) return
      observed.add(el)
      resizeObserver.observe(el)
    }
    const observeNeighbours = () => {
      if (!resizeObserver) return
      observe(host)
      const containers: HTMLElement[] = [host]
      const group = split.closest<HTMLElement>(".phone-status-group, .prompt-settings-collapsed, .prompt-settings-full")
      if (group && group !== host && host.contains(group)) containers.push(group)
      for (const container of containers) {
        for (const child of Array.from(container.children)) {
          if (!child.contains(split)) observe(child)
        }
      }
    }
    observeNeighbours()
    let mutationObserver: MutationObserver | null = null
    if (typeof Mutation === "function") {
      mutationObserver = new Mutation(records => {
        if (syncing) return
        let relevant = false
        let childrenChanged = false
        for (const record of records) {
          const target = record.target
          if (target === split || (target instanceof Node && split.contains(target))) continue
          relevant = true
          if (record.type === "childList") childrenChanged = true
        }
        if (!relevant) return
        if (childrenChanged) observeNeighbours()
        sync()
      })
      mutationObserver.observe(host, {
        childList: true,
        subtree: true,
        characterData: true,
        attributes: true,
        attributeFilter: ["style", "class", "hidden"],
      })
    }
    return () => {
      resizeObserver?.disconnect()
      mutationObserver?.disconnect()
    }
  }, [base, suffix])
  return (
    <span ref={splitRef} className={className ? `${className} machine-name-split` : "machine-name-split"} {...rest}>
      <span className="machine-name-base">{base}</span>
      <span className="machine-name-suffix">{suffix}</span>
    </span>
  )
}

export function MachineName({ name, peers, className, ...rest }: { readonly name: string; readonly peers?: readonly string[]; readonly className?: string } & Omit<HTMLAttributes<HTMLSpanElement>, "children">) {
  const { base, suffix } = splitMachineName(name, peers)
  if (!suffix) return <span className={className} {...rest}>{name}</span>
  return <SplitMachineName base={base} suffix={suffix} className={className} {...rest} />
}

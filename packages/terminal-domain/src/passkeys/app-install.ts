// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An App install, update or reinstall waiting for its owner: the kernel's signed review as readable lines, and the outcome after the owner approves.

import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"

export type AppInstallOperation = "install" | "update" | "reinstall"

/** What the kernel established about the App from its verified package; nothing else is shown. */
export interface AppInstallPrompt {
  /** The operation to read for the outcome once the owner approves. */
  readonly requestId: string
  readonly operation: AppInstallOperation
  readonly review: Readonly<Record<string, unknown>>
}

const record = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0

export function appInstallFromWire(value: unknown): AppInstallPrompt | undefined {
  if (!record(value) || !text(value["request_id"]) || !record(value["review"]) || !text(value["review"]["appId"])) return undefined
  const operation = value["operation"]
  return operation === "install" || operation === "update" || operation === "reinstall" ? { requestId: value["request_id"], operation, review: value["review"] } : undefined
}

export interface AppInstallSummary {
  /** "Install Notes", "Update Notes" or "Reinstall Notes". */
  readonly heading: string
  /** "Version 1.2 · Published by Acme". */
  readonly detail: string
  /** What the App can reach, one plain line each. */
  readonly access: readonly string[]
}

const verb: Readonly<Record<AppInstallOperation, string>> = { install: "Install", update: "Update", reinstall: "Reinstall" }
const assetVerb: Readonly<Record<string, string>> = { select: "Choose", read: "Read", create: "Create", update: "Change", activate: "Turn on" }

const assetKinds = ["workflows", "agents"] as const
const accountNamePattern = /^[a-z0-9-]{1,32}$/

function joinStrings(value: unknown, separator: string): string {
  if (!Array.isArray(value)) return ""
  let out = ""
  for (let i = 0; i < value.length; i++) {
    const item = value[i]
    if (typeof item !== "string") continue
    out = out === "" ? item : `${out}${separator}${item}`
  }
  return out
}

function hasString(value: unknown): boolean {
  if (!Array.isArray(value)) return false
  for (let i = 0; i < value.length; i++) {
    if (typeof value[i] === "string") return true
  }
  return false
}

function origin(url: string): string {
  try { return new URL(url).host } catch { return url }
}

const knownNetworkService: ReadonlyMap<string, string> = new Map([
  ["api.github.com", "GitHub"],
  ["github.com", "GitHub"],
  ["api.gitlab.com", "GitLab"],
  ["gitlab.com", "GitLab"],
  ["api.linear.app", "Linear"],
  ["api.slack.com", "Slack"],
  ["slack.com", "Slack"],
  ["api.notion.com", "Notion"],
  ["graph.microsoft.com", "Microsoft"],
  ["www.googleapis.com", "Google"],
  ["gmail.googleapis.com", "Google"],
  ["api.openai.com", "OpenAI"],
  ["api.anthropic.com", "Anthropic"],
])

const isReadMethod = (method: string): boolean => method === "GET" || method === "HEAD" || method === "OPTIONS"

function networkAccessLines(network: unknown): string[] {
  if (!Array.isArray(network)) return []
  const order: string[] = []
  const byTarget = new Map<string, { service: string | null; read: boolean; write: boolean }>()
  for (let i = 0; i < network.length; i++) {
    const destination = network[i]
    if (!record(destination) || !text(destination["origin"])) continue
    const host = origin(destination["origin"])
    const service = knownNetworkService.get(host.toLowerCase()) ?? null
    const target = service ?? host
    let entry = byTarget.get(target)
    if (!entry) {
      entry = { service, read: false, write: false }
      byTarget.set(target, entry)
      order.push(target)
    }
    const methods = destination["methods"]
    if (Array.isArray(methods)) {
      for (let j = 0; j < methods.length; j++) {
        const raw = methods[j]
        if (!text(raw)) continue
        if (isReadMethod(raw.trim().toUpperCase())) entry.read = true
        else entry.write = true
      }
    }
  }
  const lines: string[] = []
  for (let i = 0; i < order.length; i++) {
    const target = order[i]!
    const entry = byTarget.get(target)!
    if (entry.service) {
      lines.push(
        entry.read && entry.write ? `Reads and changes your ${entry.service} data`
          : entry.read ? `Reads data from ${entry.service}`
          : entry.write ? `Changes your ${entry.service} data`
          : `Connects to ${entry.service}`,
      )
    } else {
      lines.push(
        entry.read && entry.write ? `Reads and changes data on ${target}`
          : entry.read ? `Reads data from ${target}`
          : entry.write ? `Changes data on ${target}`
          : `Connects to ${target}`,
      )
    }
  }
  return lines
}

const installCopy = runtimeCardCopy.app_install

function tcpAccessLine(tcp: unknown): string | null {
  if (!record(tcp)) return null
  const dynamic = tcp["allowDynamicHosts"] === true
  const rawPorts = tcp["allowedPorts"]
  const portSet = new Set<number>()
  if (Array.isArray(rawPorts)) {
    for (let i = 0; i < rawPorts.length; i++) {
      const port = rawPorts[i]
      if (typeof port === "number" && Number.isInteger(port) && port >= 1 && port <= 65535) portSet.add(port)
    }
  }
  const ports = Array.from(portSet).sort((a, b) => a - b)
  if (dynamic) {
    if (ports.length === 0) return installCopy.tcp_dns_any
    return ports.length === 1
      ? installCopy.tcp_connect_port.replace("{port}", String(ports[0]))
      : installCopy.tcp_connect_ports.replace("{ports}", ports.join(", "))
  }
  const rawPrefixes = tcp["dnsSrvPrefixes"]
  const prefixSet = new Set<string>()
  if (Array.isArray(rawPrefixes)) {
    for (let i = 0; i < rawPrefixes.length; i++) {
      const prefix = rawPrefixes[i]
      if (text(prefix)) prefixSet.add(prefix.trim())
    }
  }
  if (prefixSet.size > 0) return installCopy.tcp_dns_srv.replace("{prefixes}", Array.from(prefixSet).join(", "))
  return null
}

/** The review's capabilities as the lines the owner reads before approving. */
export function appInstallSummary(install: AppInstallPrompt): AppInstallSummary {
  const { review } = install
  const app = String(review["appId"])
  const publisher = text(review["publisherName"]) ? review["publisherName"] : text(review["publisherId"]) ? review["publisherId"] : null
  const capabilities = record(review["capabilities"]) ? review["capabilities"] : null
  const access: string[] = capabilities ? networkAccessLines(capabilities["network"]) : []
  if (capabilities) {
    const tcpLine = tcpAccessLine(capabilities["tcp"])
    if (tcpLine) access.push(tcpLine)
    if (capabilities["deviceCamera"] === true) access.push(installCopy.device_camera)
    const clipboard = capabilities["clipboard"]
    if (Array.isArray(clipboard)) {
      for (let i = 0; i < clipboard.length; i++) {
        const mode = clipboard[i]
        if (typeof mode === "string") access.push(mode === "write" ? "Write to your clipboard" : "Read your clipboard")
      }
    }
    if (hasString(capabilities["externalFiles"])) access.push("Open files you choose")
    for (let i = 0; i < assetKinds.length; i++) {
      const kind = assetKinds[i]!
      const rawModes = capabilities[kind]
      if (!Array.isArray(rawModes)) continue
      let modesText = ""
      for (let j = 0; j < rawModes.length; j++) {
        const mode = rawModes[j]
        if (typeof mode !== "string") continue
        const label = assetVerb[mode] ?? mode
        modesText = modesText === "" ? label : `${modesText}, ${label}`
      }
      if (modesText !== "") access.push(`${modesText} ${kind}`)
    }
    const connections = capabilities["connections"]
    if (Array.isArray(connections)) {
      for (let i = 0; i < connections.length; i++) {
        const connection = connections[i]
        if (record(connection) && text(connection["generator"])) {
          access.push(`Use ${connection["generator"]}: ${joinStrings(connection["actions"], ", ")}`)
        }
      }
    }
  }
  if (install.operation === "update") {
    const accounts = appInstallAccounts(install)
    for (let i = 0; i < accounts.length; i++) {
      const account = accounts[i]!
      if (account.allow !== "read") access.push(`Allow your ${account.host} account up to "${account.allow}"`)
    }
  }
  const versionPart = text(review["version"]) ? `Version ${review["version"]}` : null
  const publisherPart = publisher ? `Published by ${publisher}` : null
  const detail = versionPart && publisherPart
    ? `${versionPart} · ${publisherPart}`
    : (versionPart ?? publisherPart ?? "")
  return {
    heading: `${verb[install.operation]} ${app}`,
    detail,
    access: access.length > 0 ? access : ["No access beyond its own data"],
  }
}

/** An account the owner binds to the App: a name for a Vault entry, for the service the App calls with a credential. */
export interface AppInstallAccount {
  /** The label the App's manifest gives the credential (`github`); the first account is named like it. */
  readonly credential: string
  readonly host: string
  /** The most the App may do with the account: the highest safety class of its declared routes. */
  readonly allow: "read" | "write" | "destructive"
}

const safetyOrder = ["read", "write", "destructive"] as const

/** The accounts an App needs bound before its first use: one per destination that names a credential. */
export function appInstallAccounts(install: AppInstallPrompt): readonly AppInstallAccount[] {
  const capabilities = record(install.review["capabilities"]) ? install.review["capabilities"] : null
  const network = capabilities ? capabilities["network"] : null
  if (!Array.isArray(network)) return []
  const accounts: AppInstallAccount[] = []
  for (let i = 0; i < network.length; i++) {
    const destination = network[i]
    if (!record(destination) || !text(destination["origin"]) || !text(destination["credential"])) continue
    let maxSafety = 0
    const routes = destination["routes"]
    if (Array.isArray(routes)) {
      for (let j = 0; j < routes.length; j++) {
        const route = routes[j]
        if (!record(route)) continue
        const safety = route["safety"]
        const index = safety === "destructive" ? 2 : safety === "write" ? 1 : 0
        if (index > maxSafety) maxSafety = index
      }
    }
    accounts.push({ credential: destination["credential"], host: origin(destination["origin"]), allow: safetyOrder[maxSafety]! })
  }
  return accounts
}

/** One account of an installed App: its name and the Vault entry it uses (an update raises the owner's accounts on these; the Connect card makes new ones). */
export interface AppAccountBinding extends AppInstallAccount {
  readonly account: string
  readonly vaultEntry: string
}

export type { AppInstallProgress, RaiseRead } from "./app-install-follow.js"

import type { AppInstallPrompt } from "@chariox/kernel-client/kernel-types"
import { appAccessLines } from "@chariox/kernel-client/app-access-lines"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"

const INSTALL_COPY = runtimeCardCopy.app_install
const OPERATION_VERB: Record<AppInstallPrompt["operation"], string> = { install: "Install", update: "Update", reinstall: "Reinstall" }
const ASSET_VERB: Record<string, string> = { read: "Read", write: "Change", run: "Run" }
const VOICE_ACCESS_LABEL: Record<string, string> = {
  listen: "Listen to your voice (speech-to-text)",
  speak: "Speak aloud (text-to-speech)",
  duplex: "Use live two-way voice (duplex)",
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === "object" && value !== null && !Array.isArray(value)
const isText = (value: unknown): value is string => typeof value === "string" && value.trim().length > 0
const strings = (value: unknown): string[] => Array.isArray(value) ? value.filter(isText) : []
const readOwn = <T extends string>(table: Record<string, T>, key: string): T | undefined =>
  Object.prototype.hasOwnProperty.call(table, key) ? table[key] : undefined

/** The App an install prompt is about, as the lines the owner reads before approving. */
export function appInstallSummary(install: AppInstallPrompt): { readonly action: string; readonly heading: string; readonly detail: string; readonly access: readonly string[] } {
  const review = isRecord(install.review) ? install.review : {}
  const publisher = isText(review["publisherName"]) ? review["publisherName"] : isText(review["publisherId"]) ? review["publisherId"] : null
  const capabilities = isRecord(review["capabilities"]) ? review["capabilities"] : {}
  const access: string[] = []
  for (const destination of Array.isArray(capabilities["network"]) ? capabilities["network"] : []) {
    if (isRecord(destination) && isText(destination["origin"])) access.push(`Connect to ${destination["origin"]} (${strings(destination["methods"]).join(", ")})`)
  }
  if (isRecord(capabilities["tcp"])) {
    const tcp = capabilities["tcp"]
    const dynamic = tcp["allowDynamicHosts"] === true
    const rawPorts = Array.isArray(tcp["allowedPorts"]) ? tcp["allowedPorts"] : []
    const ports = Array.from(new Set(rawPorts.filter((p): p is number => typeof p === "number" && Number.isInteger(p) && p >= 1 && p <= 65535))).sort((a, b) => a - b)
    if (dynamic) {
      if (ports.length === 0) {
        access.push(INSTALL_COPY.tcp_dns_any)
      } else {
        access.push(
          ports.length === 1
            ? INSTALL_COPY.tcp_connect_port.replace("{port}", String(ports[0]))
            : INSTALL_COPY.tcp_connect_ports.replace("{ports}", ports.join(", ")),
        )
      }
    } else {
      const prefixes = Array.from(new Set(strings(tcp["dnsSrvPrefixes"]).map((prefix) => prefix.trim())))
      if (prefixes.length > 0) access.push(INSTALL_COPY.tcp_dns_srv.replace("{prefixes}", prefixes.join(", ")))
    }
  }
  if (capabilities["deviceCamera"] === true) access.push(INSTALL_COPY.device_camera)
  for (const mode of strings(capabilities["clipboard"])) access.push(mode === "write" ? "Write to your clipboard" : "Read your clipboard")
  if (strings(capabilities["externalFiles"]).length > 0) access.push("Open files you choose")
  for (const kind of ["workflows", "agents"] as const) {
    const modes = strings(capabilities[kind]).map((mode) => readOwn(ASSET_VERB, mode) ?? mode)
    if (modes.length > 0) access.push(`${modes.join(", ")} ${kind}`)
  }
  for (const connection of Array.isArray(capabilities["connections"]) ? capabilities["connections"] : []) {
    if (isRecord(connection) && isText(connection["generator"])) access.push(`Use ${connection["generator"]}: ${strings(connection["actions"]).join(", ")}`)
  }
  access.push(...appAccessLines(capabilities))
  for (const mode of strings(capabilities["voice"])) {
    access.push(readOwn(VOICE_ACCESS_LABEL, mode) ?? `Use voice (${mode})`)
  }
  const action = readOwn(OPERATION_VERB, String(install.operation)) ?? "Install"
  const appId = isText(review["appId"]) ? review["appId"] : "unknown app"
  return {
    action,
    heading: `${action} ${appId}`,
    detail: [isText(review["version"]) ? `Version ${review["version"]}` : null, publisher ? `Published by ${publisher}` : null].filter(Boolean).join(" · "),
    access: access.length > 0 ? access : ["No access beyond its own data"],
  }
}

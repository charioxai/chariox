// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-09 / MP-10 / MP-11: the form produces the kernel's canonical binding.
export type VaultUseTarget =
  | { readonly kind: "site" | "totp" | "command_stdin"; readonly origin: string }
  | { readonly kind: "command_environment"; readonly name: string; readonly origin: string }
  | { readonly kind: "file"; readonly path: string }
  | { readonly kind: "web_authn"; readonly origin: string; readonly rp_id: string }
  | { readonly kind: "any_site" }
  | { readonly kind: "wifi"; readonly ssid: string }
export type VaultUseBinding = { readonly target: VaultUseTarget; readonly value_kind: "secret" | "payment_card" | "site_login" }

/** A refusal of one field of the Use, so the form can show it beside that field. */
export class VaultUseError extends Error {
  constructor(readonly field: "usage" | "variable", message: string) { super(message) }
}
export type VaultUseFields = { readonly usage: string; readonly variable: string }

function origin(value: string, field: "usage" | "variable", example: string): string {
  let url: URL
  try { url = new URL(value.includes("://") ? value : `https://${value}`) } catch { throw new VaultUseError(field, `Enter a site such as ${example}.`) }
  if (!url.hostname || url.username || url.password || !(url.protocol === "https:" || (url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname))) || url.pathname !== "/" || url.search || url.hash) throw new VaultUseError(field, `Enter one exact site origin, such as ${example}.`)
  return url.origin
}
/** A card is usable at any site: every use asks the owner, so the binding names no site. */
export const paymentCardBinding: VaultUseBinding = { target: { kind: "any_site" }, value_kind: "payment_card" }

const variablePattern = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/

function variableName(name: string): string {
  if (name && !variablePattern.test(name)) throw new VaultUseError("variable", "Enter a variable name such as CLOUDFLARE_API_TOKEN: letters, digits and underscores, not starting with a digit.")
  return name
}

/** The Use field's own value for this Kind: a site origin or an absolute file path. */
function usageValue(kind: string, value: string): string {
  if (kind === "File secret") {
    if (!value) throw new VaultUseError("usage", "Enter one use for this secret.")
    if (!value.startsWith("/") || value.endsWith("/") || value.includes("\0") || value.split("/").slice(1).some(part => !part || part === "." || part === "..")) throw new VaultUseError("usage", "Enter one absolute file path.")
    return value
  }
  if (kind === "Command secret") {
    if (!value) throw new VaultUseError("usage", "Enter the service site, such as https://api.cloudflare.com.")
    return origin(value, "usage", "https://api.cloudflare.com")
  }
  if (!value) throw new VaultUseError("usage", "Enter one use for this secret.")
  return origin(value, "usage", "https://github.com")
}

/**
 * `usage` is the site, service site or file path; `variable` is only a Command secret's environment variable name,
 * and empty sends the value on standard input.
 */
export function vaultUseBinding(kind: string, usage: string, variable = ""): VaultUseBinding {
  if (kind === "Payment card") return paymentCardBinding
  const value = usage.trim()
  let target: VaultUseTarget
  if (kind === "File secret") target = { kind: "file", path: usageValue(kind, value) }
  else if (kind === "Command secret") {
    const name = variableName(variable.trim()), site = usageValue(kind, value)
    target = name ? { kind: "command_environment", name, origin: site } : { kind: "command_stdin", origin: site }
  } else target = { kind: kind === "2FA code" ? "totp" : "site", origin: usageValue(kind, value) }
  return { target, value_kind: "secret" }
}

/** What each Use field refuses, so the form shows every error beside its own field; empty when the fields make a binding. */
export function vaultUseErrors(kind: string, usage: string, variable = ""): readonly VaultUseError[] {
  if (kind === "Payment card") return []
  const refused: VaultUseError[] = []
  for (const check of [() => kind === "Command secret" && variableName(variable.trim()), () => usageValue(kind, usage.trim())]) {
    try { check() } catch (error) { if (error instanceof VaultUseError) refused.push(error); else throw error }
  }
  return refused
}

function target(binding: unknown): VaultUseTarget | null {
  if (!binding || typeof binding !== "object" || !("target" in binding)) return null
  return (binding.target as VaultUseTarget | undefined) ?? null
}

function originHost(value: string): string {
  try { return new URL(value).host || value } catch { return value }
}

/** The full use of an entry: "CLOUDFLARE_API_TOKEN for api.cloudflare.com", "stdin for …", a site host or a file path. */
export function vaultUseLabel(binding: unknown): string | null {
  const use = target(binding)
  switch (use?.kind) {
    case "wifi": return typeof use.ssid === "string" ? `Wi-Fi · ${use.ssid}` : null
    case "site": case "totp": case "web_authn": return typeof use.origin === "string" ? originHost(use.origin) : null
    case "command_stdin": return typeof use.origin === "string" ? `stdin for ${originHost(use.origin)}` : null
    case "command_environment": return typeof use.name === "string" && typeof use.origin === "string" ? `${use.name} for ${originHost(use.origin)}` : null
    case "file": return typeof use.path === "string" ? use.path : null
    default: return null
  }
}

/** The form fields that produce this entry's binding, to start an edit from. */
export function vaultUseFields(binding: unknown): VaultUseFields | null {
  const use = target(binding)
  switch (use?.kind) {
    case "site": case "totp": return typeof use.origin === "string" ? { usage: use.origin, variable: "" } : null
    case "command_stdin": return typeof use.origin === "string" ? { usage: use.origin, variable: "" } : null
    case "command_environment": return typeof use.name === "string" && typeof use.origin === "string" ? { usage: use.origin, variable: use.name } : null
    case "file": return typeof use.path === "string" ? { usage: use.path, variable: "" } : null
    default: return null
  }
}

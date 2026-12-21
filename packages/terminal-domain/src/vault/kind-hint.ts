// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A Password is the default Kind, so a secret that is plainly an API key says so instead of being saved as browser fill.
const tokenShaped = /^(?:(?:sk|pk|rk|re|ghp|gho|ghs|ghu|github_pat|xox[abprs]|glpat|shpat|npm|AKIA|AIza)[-_A-Za-z0-9]{12,}|eyJ[\w-]+\.[\w-]+\.[\w-]+|[A-Za-z0-9_-]{32,})$/

export function looksLikeApiKey(value: string): boolean { return tokenShaped.test(value.trim()) }

/** Whether the Use names an API host: its host name starts with `api.`. */
export function isApiSite(usage: string): boolean {
  const value = usage.trim()
  if (!value) return false
  try { return new URL(value.includes("://") ? value : `https://${value}`).hostname.startsWith("api.") } catch { return false }
}

/** True when a Password's Use or value says the person is saving an API key. */
export function suggestsApiKey(kind: string, usage: string, valueLooksLikeToken: boolean): boolean {
  return kind === "Password" && (valueLooksLikeToken || isApiSite(usage))
}

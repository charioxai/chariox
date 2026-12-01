import assert from "node:assert/strict"
import test from "node:test"

import { handleProviderSlashCommand, resolveProviderAccountAlias, type ProviderCommandHandlerDeps } from "./provider-command-handlers.js"

test("native account import exposes the registered account without login or default changes", async () => {
  const notices: string[] = []
  const imported: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    importNativeProviderAccountProfile: async (provider) => {
      imported.push(provider)
      return {
        owner_user_id: "owner-a", provider: "claude", profile_id: "opaque-native-id",
        label: "claude-2", origin: "default", is_default: false,
        auth_state: "not_configured", materializations: [],
        usage: { provider: "claude", profile_id: "opaque-native-id", availability: "unavailable", meters: [], source: "provider_not_observed" },
      }
    },
    startProviderLogin: async () => { throw new Error("Import must not start login") },
    setDefaultProviderAccountProfile: async () => { throw new Error("Import must preserve the default") },
  }
  await handleProviderSlashCommand(deps, {
    kind: "provider", raw: "/provider accounts import-native claude", value: "accounts import-native claude",
  })
  assert.deepEqual(imported, ["claude"])
  assert.match(notices.join("\n"), /import-native: claude claude-2/)
  assert.doesNotMatch(notices.join("\n"), /opaque-native-id/)
})

test("provider account list explains unavailable usage and exhausted limits", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "codex",
      profile_id: "secondary",
      label: "Validation",
      origin: "chariox_created",
      is_default: false,
      auth_state: "authenticated",
      usage: {
        profile_id: "secondary",
        provider: "codex",
        availability: "available",
        meters: [{
          meter_id: "primary",
          label: "Primary",
          kind: "rolling_limit",
          scope: "account",
          used_percent: 100,
          resets_at_ms: Date.now() + 3_600_000,
          state: "exhausted",
          source: "codex.app_server",
          observed_at_ms: Date.now(),
        }],
        source: "codex.app_server",
      },
      materializations: [],
    }, {
      owner_user_id: "owner-a",
      provider: "opencode",
      profile_id: "default",
      label: "opencode-1",
      origin: "default",
      is_default: true,
      auth_state: "authenticated",
      services: [{
        service_id: "opencode",
        label: "OpenCode Zen",
        auth_state: "authenticated",
        credential_type: "api_key",
        billing_kind: "prepaid",
      }, {
        service_id: "opencode-go",
        label: "OpenCode Go",
        auth_state: "authenticated",
        credential_type: "api_key",
        billing_kind: "subscription",
      }, {
        service_id: "openai",
        label: "OpenAI",
        auth_state: "authenticated",
        credential_type: "oauth",
      }],
      usage: {
        profile_id: "default",
        provider: "opencode",
        availability: "unavailable",
        meters: [],
        source: "opencode.local_stats",
        management_url: "https://opencode.ai/console/go",
      },
      materializations: [],
    }],
  }

  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts list", value: "accounts list" })

  assert.match(notices.join("\n"), /100% used · exhausted · resets in 1h/)
  assert.match(notices.join("\n"), /not reported \(OpenCode exposes local stats, not upstream balance\)/)
  assert.match(notices.join("\n"), /OpenCode Zen authenticated \(api key\/prepaid\)/)
  assert.match(notices.join("\n"), /OpenCode Go authenticated \(api key\/subscription\)/)
  assert.ok(notices.join("\n").includes("https://opencode.ai/console/go"))
  assert.match(notices.join("\n"), /OpenAI authenticated \(oauth\)/)
  assert.doesNotMatch(notices.join("\n"), /secondary|owner@example.com/)
})

test("provider account list renders every subscription window meter with labels", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "claude",
      profile_id: "opaque-claude-id",
      label: "Pro",
      origin: "chariox_created",
      is_default: true,
      auth_state: "authenticated",
      usage: {
        profile_id: "opaque-claude-id",
        provider: "claude",
        availability: "available",
        meters: [{
          meter_id: "rate_limit/five_hour",
          label: "5-hour",
          kind: "rolling_limit",
          scope: "account",
          used_percent: 84,
          resets_at_ms: Date.now() + 7_200_000,
          state: "warning",
          source: "claude.status_line",
          observed_at_ms: Date.now(),
        }, {
          meter_id: "rate_limit/seven_day",
          label: "Weekly",
          kind: "rolling_limit",
          scope: "account",
          used_percent: 31,
          resets_at_ms: Date.now() + 5 * 86_400_000,
          state: "healthy",
          source: "claude.status_line",
          observed_at_ms: Date.now(),
        }],
        source: "claude.native_usage",
      },
      materializations: [],
    }],
  }

  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts list", value: "accounts list" })

  const rendered = notices.join("\n")
  assert.match(rendered, /5-hour 84% used · nearing limit · resets in 2h \| Weekly 31% used · resets in 5d/)
})

test("provider account list says a window past its reset is not measured yet", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "claude",
      profile_id: "opaque-claude-id",
      label: "Pro",
      origin: "chariox_created",
      is_default: true,
      auth_state: "authenticated",
      usage: {
        profile_id: "opaque-claude-id",
        provider: "claude",
        availability: "available",
        meters: [{
          meter_id: "rate_limit/five_hour",
          label: "5-hour",
          kind: "rolling_limit",
          scope: "account",
          resets_at_ms: Date.now() - 60_000,
          state: "unknown",
          source: "refresh",
          observed_at_ms: Date.now() - 6 * 3_600_000,
        }],
        source: "refresh",
      },
      materializations: [],
    }],
  }

  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts list", value: "accounts list" })

  assert.match(notices.join("\n"), /authenticated · not measured yet/)
  assert.doesNotMatch(notices.join("\n"), /no reported value/)
})

test("provider account list preserves the source reason when meters have no values", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "claude",
      profile_id: "opaque-claude-id",
      label: "Pro",
      origin: "chariox_created",
      is_default: true,
      auth_state: "authenticated",
      usage: {
        profile_id: "opaque-claude-id",
        provider: "claude",
        availability: "partial",
        meters: [{
          meter_id: "rate_limit/five_hour",
          label: "5-hour",
          kind: "rolling_limit",
          scope: "account",
          state: "unknown",
          source: "claude.status_line",
          observed_at_ms: Date.now(),
        }],
        source: "provider_not_observed",
      },
      materializations: [],
    }],
  }

  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts list", value: "accounts list" })

  assert.match(notices.join("\n"), /partially reported \(provider has not exposed usage yet\)/)
  assert.doesNotMatch(notices.join("\n"), /no reported value/)
})

test("provider account actions accept aliases while keeping profile ids internal", async () => {
  const calls: string[] = []
  const notices: string[] = []
  const profile: Awaited<ReturnType<NonNullable<ProviderCommandHandlerDeps["listProviderAccountProfiles"]>>>[number] = {
    owner_user_id: "owner-a",
    provider: "codex",
    profile_id: "opaque-profile-id",
    label: "codex-2",
    origin: "chariox_created",
    is_default: false,
    auth_state: "authenticated",
    identity_summary: "owner@example.com",
    usage: {
      profile_id: "opaque-profile-id",
      provider: "codex",
      availability: "unavailable",
      meters: [],
      source: "provider_api_unavailable",
    },
    materializations: [],
  }
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [profile],
    setDefaultProviderAccountProfile: async (provider, profileId) => {
      calls.push(`${provider}:${profileId}`)
      return { ...profile, is_default: true }
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider accounts default codex codex-2",
    value: "accounts default codex codex-2",
  })

  assert.deepEqual(calls, ["codex:opaque-profile-id"])
  assert.deepEqual(notices, ["default: codex codex-2"])
})

test("provider account creation permits automatic aliases", async () => {
  const labels: string[] = []
  const profile = {
    owner_user_id: "owner-a",
    provider: "codex",
    profile_id: "opaque-profile-id",
    label: "codex-2",
    origin: "chariox_created" as const,
    is_default: false,
    auth_state: "not_configured" as const,
    usage: {
      profile_id: "opaque-profile-id",
      provider: "codex",
      availability: "unavailable" as const,
      meters: [],
      source: "provider_not_observed",
    },
    materializations: [],
  }
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: () => {},
    createProviderAccountProfile: async (_provider, label) => {
      labels.push(label)
      return profile
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider accounts add codex",
    value: "accounts add codex",
  })

  assert.deepEqual(labels, [""])
})

test("provider login targets the explicitly selected account profile", async () => {
  const starts: Array<{ provider: string; accountProfile?: string }> = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: () => {},
    listProviderAccountProfiles: async () => [{
      owner_user_id: "user-1",
      provider: "codex",
      profile_id: "opaque-secondary-id",
      label: "secondary",
      origin: "chariox_created",
      is_default: false,
      auth_state: "authenticated",
      usage: {
        profile_id: "opaque-secondary-id",
        provider: "codex",
        availability: "unavailable",
        source: "test",
      },
    }],
    startProviderLogin: async (provider, accountProfile) => {
      starts.push(accountProfile === undefined ? { provider } : { provider, accountProfile })
      return {
        provider,
        account_profile: accountProfile ?? "default",
        login_kind: "chatgptDeviceCode",
        login_id: null,
        auth_url: null,
        verification_url: null,
        user_code: null,
      }
    },
  }

  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider login codex secondary", value: "login codex secondary" })

  assert.deepEqual(starts, [{ provider: "codex", accountProfile: "opaque-secondary-id" }])
})

test("provider status, logout, and reauth reject an unknown account alias before provider work", async () => {
  const footers: Array<{ message: string; tone: "info" | "error" }> = []
  const providerCalls: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message, tone) => footers.push({ message, tone }),
    appendNotice: () => {},
    listProviderAccountProfiles: async () => [],
    getProviderAuthStatus: async () => {
      providerCalls.push("status")
      throw new Error("status should not run")
    },
    logoutProvider: async () => {
      providerCalls.push("logout")
      throw new Error("logout should not run")
    },
    startProviderLogin: async () => {
      providerCalls.push("login")
      throw new Error("login should not run")
    },
  }

  for (const action of ["status", "logout", "reauth"]) {
    await handleProviderSlashCommand(deps, {
      kind: "provider",
      raw: `/provider ${action} codex missing-account`,
      value: `${action} codex missing-account`,
    })
  }

  assert.deepEqual(providerCalls, [])
  assert.deepEqual(footers, Array.from({ length: 3 }, () => ({
    message: "provider account alias missing-account was not found for codex",
    tone: "error" as const,
  })))
})

test("provider account alias resolution trims whitespace and ignores case without exposing ids", async () => {
  const footers: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message) => footers.push(message),
    appendNotice: () => {},
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "codex",
      profile_id: "opaque-stable-id",
      label: "Validation",
      origin: "chariox_created",
      is_default: false,
      auth_state: "authenticated",
      usage: { profile_id: "opaque-stable-id", provider: "codex", availability: "unavailable", source: "test" },
    }],
  }

  assert.equal(await resolveProviderAccountAlias(deps, "codex", "  Validation  "), "opaque-stable-id")
  assert.equal(await resolveProviderAccountAlias(deps, "codex", "\tvalidation\n"), "opaque-stable-id")
  assert.deepEqual(footers, [])
})

test("provider account alias resolution rejects ambiguous folded labels", async () => {
  const footers: string[] = []
  const profiles = [
    {
      owner_user_id: "owner-a",
      provider: "codex",
      profile_id: "uppercase-id",
      label: "Validation",
      origin: "chariox_created" as const,
      is_default: false,
      auth_state: "authenticated" as const,
      usage: { profile_id: "uppercase-id", provider: "codex", availability: "unavailable" as const, source: "test" },
    },
    {
      owner_user_id: "owner-a",
      provider: "codex",
      profile_id: "lowercase-id",
      label: "validation",
      origin: "chariox_created" as const,
      is_default: false,
      auth_state: "authenticated" as const,
      usage: { profile_id: "lowercase-id", provider: "codex", availability: "unavailable" as const, source: "test" },
    },
  ]
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message) => footers.push(message),
    appendNotice: () => {},
    listProviderAccountProfiles: async () => profiles,
  }

  assert.equal(await resolveProviderAccountAlias(deps, "codex", "Validation"), "uppercase-id")
  assert.equal(await resolveProviderAccountAlias(deps, "codex", "validation"), "lowercase-id")
  assert.equal(await resolveProviderAccountAlias(deps, "codex", "VALIDATION"), null)
  assert.deepEqual(footers, ["provider account alias VALIDATION was not found for codex"])
})

test("provider account actions reject unknown aliases with public-label errors and no mutation", async () => {
  const footers: Array<{ message: string; tone: "info" | "error" }> = []
  const mutations: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message, tone) => footers.push({ message, tone }),
    appendNotice: () => {},
    listProviderAccountProfiles: async () => [],
    setDefaultProviderAccountProfile: async () => {
      mutations.push("default")
      throw new Error("default switch should not run")
    },
    refreshProviderAccountProfile: async () => {
      mutations.push("refresh")
      throw new Error("refresh should not run")
    },
    removeProviderAccountProfile: async () => {
      mutations.push("remove")
      throw new Error("remove should not run")
    },
  }

  for (const action of ["refresh", "default", "remove"]) {
    await handleProviderSlashCommand(deps, {
      kind: "provider",
      raw: `/provider accounts ${action} codex missing`,
      value: `accounts ${action} codex missing`,
    })
  }

  assert.deepEqual(mutations, [])
  assert.deepEqual(footers, Array.from({ length: 3 }, () => ({
    message: "provider account alias missing was not found for codex",
    tone: "error" as const,
  })))
})

test("provider status resolves a padded alias to the stable id and reports only public labels", async () => {
  const statuses: Array<{ provider: string; accountProfile?: string | undefined }> = []
  const notices: string[] = []
  const footers: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message) => footers.push(message),
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a",
      provider: "codex",
      profile_id: "opaque-stable-id",
      label: "Validation",
      origin: "chariox_created",
      is_default: false,
      auth_state: "authenticated",
      identity_summary: "owner@example.com",
      usage: { profile_id: "opaque-stable-id", provider: "codex", availability: "unavailable", source: "test" },
    }],
    getProviderAuthStatus: async (provider, accountProfile) => {
      statuses.push({ provider, ...(accountProfile === undefined ? {} : { accountProfile }) })
      return {
        provider,
        account_profile: accountProfile ?? "default",
        auth_state: "authenticated",
        identity_summary: "owner@example.com",
        login_hint: null,
        detected_version: null,
      }
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider status codex VALIDATION",
    value: "status codex VALIDATION",
  })

  assert.deepEqual(statuses, [{ provider: "codex", accountProfile: "opaque-stable-id" }])
  const rendered = [...notices, ...footers].join("\n")
  assert.match(rendered, /codex\/Validation/)
  assert.doesNotMatch(rendered, /opaque-stable-id/)
})

test("provider login and reauth pass a --method enrollment selection to the kernel", async () => {
  const starts: Array<{ provider: string; accountProfile?: string; method?: string }> = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: () => {},
    listProviderAccountProfiles: async () => [{
      owner_user_id: "user-1",
      provider: "codex",
      profile_id: "opaque-secondary-id",
      label: "secondary",
      origin: "chariox_created",
      is_default: false,
      auth_state: "authenticated",
      usage: {
        profile_id: "opaque-secondary-id",
        provider: "codex",
        availability: "unavailable",
        source: "test",
      },
    }],
    logoutProvider: async () => ({
      kind: "logged_out",
      result: { provider: "codex", account_profile: "opaque-secondary-id", local_only: false },
    }),
    startProviderLogin: async (provider, accountProfile, method) => {
      starts.push({
        provider,
        ...(accountProfile === undefined ? {} : { accountProfile }),
        ...(method === undefined ? {} : { method }),
      })
      return {
        provider,
        account_profile: accountProfile ?? "default",
        login_kind: method ? `${method}:started` : "chatgptDeviceCode",
        login_id: null,
        auth_url: null,
        verification_url: null,
        user_code: null,
      }
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider login codex secondary --method device_code",
    value: "login codex secondary --method device_code",
  })
  assert.deepEqual(starts, [{
    provider: "codex",
    accountProfile: "opaque-secondary-id",
    method: "device_code",
  }])

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider reauth codex secondary --method terminal",
    value: "reauth codex secondary --method terminal",
  })
  assert.deepEqual(starts[1], {
    provider: "codex",
    accountProfile: "opaque-secondary-id",
    method: "terminal",
  })

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider login codex secondary",
    value: "login codex secondary",
  })
  assert.equal(starts[2]?.method, undefined)
})

test("provider login rejects --method without a value", async () => {
  const footers: Array<{ message: string; tone: string }> = []
  let started = false
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message, tone) => footers.push({ message, tone }),
    appendNotice: () => {},
    startProviderLogin: async () => {
      started = true
      throw new Error("login must not start")
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider login codex secondary --method",
    value: "login codex secondary --method",
  })

  assert.equal(started, false)
  assert.deepEqual(footers, [{
    message: "--method requires an enrollment method",
    tone: "error",
  }])
})

test("account listing reports credential kind without exposing ids", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [
      {
        owner_user_id: "owner-a",
        provider: "codex",
        profile_id: "opaque-managed",
        label: "Managed",
        origin: "chariox_created",
        is_default: true,
        auth_state: "authenticated",
        credential_kind: "subscription",
        usage: {
          profile_id: "opaque-managed",
          provider: "codex",
          availability: "unavailable",
          meters: [],
          source: "test",
        },
      },
      {
        owner_user_id: "owner-a",
        provider: "claude",
        profile_id: "opaque-claude",
        label: "Claude Work",
        origin: "chariox_created",
        is_default: false,
        auth_state: "not_configured",
        credential_kind: null,
        credential_kind_not_reported_reason:
          "the provider-native login does not report the resulting credential type",
        usage: {
          profile_id: "opaque-claude",
          provider: "claude",
          availability: "unavailable",
          meters: [],
          source: "test",
        },
      },
    ],
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider accounts list",
    value: "accounts list",
  })

  const rendered = notices.join("\n")
  assert.match(rendered, /codex Managed \[default\] · subscription/)
  assert.match(rendered, /kind not reported \(the provider-native login does not report the resulting credential type\)/)
  assert.doesNotMatch(rendered, /opaque-managed|opaque-claude/)
})

test("accounts add with --method enrolls the new alias through the chosen mode", async () => {
  const enrollments: Array<{ provider: string; accountProfile?: string; method?: string }> = []
  const footers: string[] = []
  const created = {
    owner_user_id: "owner-a",
    provider: "codex",
    profile_id: "opaque-new-profile",
    label: "Fresh",
    origin: "chariox_created" as const,
    is_default: false,
    auth_state: "not_configured" as const,
    credential_kind: "subscription" as const,
    usage: {
      profile_id: "opaque-new-profile",
      provider: "codex",
      availability: "unavailable" as const,
      meters: [],
      source: "test",
    },
  }
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: (message) => footers.push(message),
    appendNotice: () => {},
    createProviderAccountProfile: async () => created,
    startProviderLogin: async (provider, accountProfile, method) => {
      enrollments.push({
        provider,
        ...(accountProfile === undefined ? {} : { accountProfile }),
        ...(method === undefined ? {} : { method }),
      })
      return {
        provider,
        account_profile: accountProfile ?? "default",
        login_kind: method ? `${method}:started` : "chatgptDeviceCode",
        login_id: null,
        auth_url: null,
        verification_url: null,
        user_code: null,
      }
    },
  }

  await handleProviderSlashCommand(deps, {
    kind: "provider",
    raw: "/provider accounts add codex Fresh --method device_code",
    value: "accounts add codex Fresh --method device_code",
  })

  assert.deepEqual(enrollments, [{
    provider: "codex",
    accountProfile: "opaque-new-profile",
    method: "device_code",
  }])
  assert.match(footers.join(" "), /enrollment started/)
})

test("MP-08/MP-11 TUI setup-token --run uses the kernel login workflow and explicit replacement", async () => {
  const calls: unknown[] = []
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    listProviderAccountProfiles: async () => [{ owner_user_id: "local", provider: "claude", profile_id: "work", label: "work", origin: "chariox_created", is_default: true, auth_state: "authenticated", materializations: [], usage: { provider: "claude", profile_id: "work", availability: "unavailable", meters: [], source: "not_observed" } }],
    currentProviderId: () => "claude", flashFooter: () => {}, appendNotice: (message) => notices.push(message),
    readSecret: async () => { throw new Error("token must stay inside kernel") },
    runProviderSetupToken: async (profile, replace) => { calls.push([profile, replace]); return { provider: "claude", account_profile: profile, login_kind: "terminal", login_id: "capture-1", auth_url: null, verification_url: null, user_code: null } },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider setup-token claude work --run --replace", value: "setup-token claude work --run --replace" })
  assert.deepEqual(calls, [["work", true]])
  assert.match(notices.join("\n"), /login-status capture-1/)
})

test("MP-08/MP-11 rejected setup token keeps its recovery message visible", async () => {
  const notices: string[] = []
  const footers: Array<{ message: string; tone: string }> = []
  const message = "Claude rejected the setup token: it is invalid, expired or revoked. Nothing was stored. Choose Log in in Provider Accounts to open the Claude authorization link."
  await handleProviderSlashCommand({
    currentProviderId: () => "claude-headless",
    flashFooter: (message, tone) => footers.push({ message, tone }),
    appendNotice: message => notices.push(message),
    readSecret: async () => "synthetic-token",
    storeProviderSetupToken: async () => { throw new Error(`${message} synthetic-token`) },
  }, { kind: "provider", raw: "/provider setup-token claude default --paste --replace", value: "setup-token claude default --paste --replace" })
  assert.deepEqual(notices, [`${message} <redacted>`])
  assert.equal(footers.at(-1)?.tone, "error")
})

// MP-08/MP-10/MP-11: default setup asks the kernel to authorize, never the user to mint a token.
test("MP-08/MP-10/MP-11 setup-token defaults to OAuth and paste is advanced", async () => {
  const calls: unknown[] = []
  await handleProviderSlashCommand({
    currentProviderId: () => "claude", flashFooter: () => {}, appendNotice: () => {},
    readSecret: async () => { throw new Error("must not ask for an existing token") },
    runProviderSetupToken: async (profile, replace) => { calls.push([profile, replace]); return { provider: "claude", account_profile: profile, login_kind: "terminal_setup_token", login_id: "login-1", auth_url: null, verification_url: null, user_code: null } },
  }, { kind: "provider", raw: "/provider setup-token claude", value: "setup-token claude" })
  assert.deepEqual(calls, [["default", false]])
})


test("MP-08/MP-10/MP-11 Claude reauth opens OAuth without logging out", async () => {
  const calls: string[] = []
  await handleProviderSlashCommand({
    currentProviderId: () => "claude", flashFooter: () => {}, appendNotice: () => {},
    logoutProvider: async () => { calls.push("logout"); return {kind: "logged_out", result: {provider: "claude", account_profile: "default", local_only: false}} },
    startProviderLogin: async () => { calls.push("legacy"); return {provider: "claude", account_profile: "default", login_kind: "terminal", login_id: "legacy", auth_url: null, verification_url: null, user_code: null} },
    runProviderSetupToken: async (profile, replace) => { calls.push(`oauth:${profile}:${replace}`); return {provider: "claude", account_profile: profile, login_kind: "terminal_setup_token", login_id: "login-1", auth_url: null, verification_url: null, user_code: null} },
  }, {kind: "provider", raw: "/provider reauth claude", value: "reauth claude"})
  assert.deepEqual(calls, ["oauth:default:true"])
})

// MP-08 / MP-10 / MP-11: machine inventory actions carry stable IDs, not aliases.
for (const provider of ["claude", "claude-p", "claude-headless"]) {
  test(`MP-08 / MP-10 / MP-11 ${provider} refresh accepts the inventory profile ID`, async () => {
    const profile = {
      owner_user_id: "local", provider: "claude", profile_id: "claude-1-opaque", label: "miguel",
      origin: "chariox_created" as const, is_default: true, auth_state: "authenticated" as const,
      usage: {provider: "claude", profile_id: "claude-1-opaque", availability: "unavailable" as const, source: "test"},
    }
    const calls: string[] = [], errors: string[] = []
    const deps: ProviderCommandHandlerDeps = {
      currentProviderId: () => provider, appendNotice: () => {},
      flashFooter: (message, tone) => {if (tone === "error") errors.push(message)},
      listProviderAccountProfiles: async () => [profile],
      refreshProviderAccountProfile: async (_provider, id) => {calls.push(id);return profile},
    }
    assert.equal(await resolveProviderAccountAlias(deps, provider, profile.profile_id), profile.profile_id)
    await handleProviderSlashCommand(deps, {kind: "provider",
      raw: `/provider accounts refresh ${provider} ${profile.profile_id}`,
      value: `accounts refresh ${provider} ${profile.profile_id}`})
    assert.deepEqual(calls, [profile.profile_id])
    assert.deepEqual(errors, [])
  })
}

test("account copy discovery identifies the source without selecting a remote profile", async () => {
  const notices: string[] = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude", flashFooter() {}, appendNotice: value => notices.push(value),
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "ma", source_label: "A", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => { assert.fail("discovery must transfer nothing") },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy", value: "accounts copy" })
  assert.match(notices.join("\n"), /Work · on A · Copy login to this machine/)
  assert.match(notices.join("\n"), /\/provider accounts copy a work/)
})

test("a completed login copy never selects its profile on a newly selected kernel", async () => {
  let target = "b"
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude", flashFooter() {}, appendNotice() {},
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "ma", source_label: "A", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => { target = "c"; return { operation_id: "op", provider: "claude", source_profile_id: "work", target_kernel_id: "b", account_profile: "copied" } },
    getRelayStatus: async () => ({ daemon_id: target }),
    applyAccountSelection: async () => { assert.fail("the receiving kernel is no longer selected") },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
})

test("a login copy never selects its profile after the same kernel connection is replaced", async () => {
  let connection = {}
  const deps = Object.assign({
    currentProviderId: () => "claude", flashFooter() {}, appendNotice() {},
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "ma", source_label: "A", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => ({ operation_id: "op", provider: "claude", source_profile_id: "work", target_kernel_id: "b", account_profile: "copied" }),
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { connection = {} },
    applyAccountSelection: async () => { assert.fail("the copy belongs to the previous connection") },
  } satisfies ProviderCommandHandlerDeps, { accountCopyBinding: () => connection })
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
})

test("session process command opens the live read-only view", async () => {
  let opened = false
  await handleProviderSlashCommand({ currentProviderId: () => "codex", flashFooter: () => {}, appendNotice: () => {}, openSessionProcesses: () => { opened = true } }, { kind: "provider", raw: "/processes", value: "session-processes" })
  assert.equal(opened, true)
})

test("a waiting login copy never selects a profile or claims installation", async () => {
  const notices: string[] = []
  const selected: string[] = []
  let refreshes = 0
  const wait = { operation_id: "operation", source_kernel_id: "a", target_kernel_id: "b", target_label: "Receiving machine", expires_at_ms: Date.now() + 600_000 }
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude", flashFooter() {}, appendNotice: value => notices.push(value),
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "machine", source_label: "Source", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => wait,
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { refreshes++ },
    applyAccountSelection: async profile => { selected.push(profile) },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
  assert.deepEqual(selected, [], "a pending copy has no installed profile to select")
  assert.equal(refreshes, 0, "a pending response does not confirm installation")
  assert.match(notices.join("\n"), /[Ww]aiting.*Vault.*Receiving machine/)
  assert.doesNotMatch(notices.join("\n"), /Login copied/)
})

test("a completed login copy retains selection on the same receiving connection", async () => {
  const notices: string[] = []
  const selected: string[] = []
  let refreshes = 0
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "claude", flashFooter() {}, appendNotice: value => notices.push(value),
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "machine", source_label: "Source", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => ({ operation_id: "operation", provider: "claude", source_profile_id: "work", target_kernel_id: "b", account_profile: "copied" }),
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { refreshes++ },
    applyAccountSelection: async profile => { selected.push(profile) },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
  assert.deepEqual(selected, ["copied"])
  assert.equal(refreshes, 1)
  assert.match(notices.join("\n"), /Login copied/)
})


test("a pending login copy follows the same operation to installed on its receiving connection", async () => {
  const notices: string[] = [], selected: string[] = []
  let refreshes = 0
  const wait = { operation_id: "pending-operation", source_kernel_id: "a", target_kernel_id: "b", target_label: "Receiving machine", expires_at_ms: Date.now() + 600_000 }
  const receipt = { operation_id: wait.operation_id, provider: "claude", source_profile_id: "work", target_kernel_id: "b", account_profile: "copied" }
  let resolve!: (value: typeof receipt) => void
  const completion = new Promise<typeof receipt>(done => { resolve = done })
  const followed: string[] = []
  const connection = {}
  const deps = Object.assign({
    currentProviderId: () => "claude", flashFooter() {}, appendNotice: (value: string) => notices.push(value),
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "machine", source_label: "Source", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => wait,
    accountCopyBinding: () => connection,
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { refreshes++ },
    applyAccountSelection: async (profile: string) => { selected.push(profile) },
  } satisfies ProviderCommandHandlerDeps, {
    followProviderAccountCopy: async (_offer: unknown, pending: typeof wait, binding: object | undefined) => {
      assert.equal(binding, connection)
      followed.push(pending.operation_id)
      return completion
    },
  })
  const command = handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
  await new Promise<void>(done => setImmediate(done))
  assert.deepEqual(selected, [], "pending cannot select an installed profile")
  assert.equal(refreshes, 0)
  assert.match(notices.join("\n"), /Waiting.*Vault.*Receiving machine/)
  assert.doesNotMatch(notices.join("\n"), /Login copied/)
  resolve(receipt)
  await command
  assert.deepEqual(selected, ["copied"], "unlock settlement must select the installed profile without a second copy command")
  assert.equal(refreshes, 1)
  assert.deepEqual(followed, [wait.operation_id])
  assert.equal(notices.filter(notice => notice.includes("Login copied")).length, 1)
})

test("a pending login copy reports the kernel's final failure without selecting a profile", async () => {
  const notices: string[] = [], errors: string[] = [], selected: string[] = [], followed: string[] = []
  let refreshes = 0
  const wait = { operation_id: "failed-operation", source_kernel_id: "a", target_kernel_id: "b", target_label: "Receiving machine", expires_at_ms: Date.now() + 600_000 }
  const deps = Object.assign({
    currentProviderId: () => "claude", flashFooter: (value: string, tone: "info" | "error") => { if (tone === "error") errors.push(value) }, appendNotice: (value: string) => notices.push(value),
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "machine", source_label: "Source", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => wait,
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { refreshes++ },
    applyAccountSelection: async (profile: string) => { selected.push(profile) },
  } satisfies ProviderCommandHandlerDeps, {
    followProviderAccountCopy: async (_offer: unknown, pending: typeof wait) => {
      followed.push(pending.operation_id)
      throw Object.assign(new Error("Receiving CLI missing; install it there, then retry the copy"), { code: "provider_account_copy_cli_missing" })
    },
  })
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
  assert.match(errors.join("\n"), /Receiving CLI missing/)
  assert.deepEqual(followed, [wait.operation_id])
  assert.deepEqual(selected, [])
  assert.equal(refreshes, 0)
  assert.doesNotMatch(notices.join("\n"), /Login copied/)
})


test("a pending login copy cannot select or announce success after its connection changes", async () => {
  let connection = {}
  const original = connection
  const selected: string[] = [], notices: string[] = []
  let refreshes = 0
  const wait = { operation_id: "operation", source_kernel_id: "a", target_kernel_id: "b", target_label: "Target", expires_at_ms: Date.now() + 600_000 }
  const deps = Object.assign({
    currentProviderId: () => "claude", flashFooter() {}, appendNotice: (value: string) => notices.push(value),
    accountCopyBinding: () => connection,
    listProviderAccountCopyOffers: async () => [{ source_kernel_id: "a", source_machine_id: "machine", source_label: "Source", source_key_thumbprint: "pin", target_kernel_id: "b", provider: "claude", account_profile: "work", label: "Work" }],
    copyProviderAccountFromKernel: async () => wait,
    getRelayStatus: async () => ({ daemon_id: "b" }),
    refreshMachineInventory: async () => { refreshes++ },
    applyAccountSelection: async (value: string) => { selected.push(value) },
  } satisfies ProviderCommandHandlerDeps, {
    followProviderAccountCopy: async (_offer: unknown, pending: typeof wait, binding: object | undefined) => {
      assert.equal(binding, original)
      assert.equal(pending.operation_id, wait.operation_id)
      connection = {}
      return { operation_id: wait.operation_id, provider: "claude", source_profile_id: "work", target_kernel_id: "b", account_profile: "installed" }
    },
  })
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider accounts copy a work", value: "accounts copy a work" })
  assert.deepEqual(selected, [])
  assert.equal(refreshes, 0)
  assert.doesNotMatch(notices.join("\n"), /Login copied/)
})

test("logout of a shared login says it only removed this machine's copy and --everywhere is explicit", async () => {
  const notices: string[] = []
  const requests: Array<{ provider: string; accountProfile: string | undefined; endEverywhere: boolean | undefined }> = []
  const deps: ProviderCommandHandlerDeps = {
    currentProviderId: () => "codex",
    flashFooter: () => {},
    appendNotice: (message) => notices.push(message),
    listProviderAccountProfiles: async () => [{
      owner_user_id: "owner-a", provider: "codex", profile_id: "opaque-copy-id", label: "copy",
      origin: "chariox_created", is_default: false, auth_state: "authenticated", materializations: [],
      usage: { profile_id: "opaque-copy-id", provider: "codex", availability: "unavailable", meters: [], source: "provider_not_observed" },
    }],
    logoutProvider: async (provider, accountProfile, endEverywhere) => {
      requests.push({ provider, accountProfile, endEverywhere })
      return {
        kind: "logged_out",
        result: { provider, account_profile: "opaque-copy-id", local_only: !endEverywhere },
      }
    },
  }
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider logout codex copy", value: "logout codex copy" })
  assert.match(notices[0] ?? "", /logged out on this machine only; other machines keep their copy/)
  await handleProviderSlashCommand(deps, { kind: "provider", raw: "/provider logout codex copy --everywhere", value: "logout codex copy --everywhere" })
  const everywhere = notices[1]
  assert.equal(notices.length, 2)
  assert.ok(everywhere, "the --everywhere logout confirms")
  assert.match(everywhere, / logged out$/)
  assert.doesNotMatch(everywhere, /this machine only/)
  assert.deepEqual(requests, [
    { provider: "codex", accountProfile: "opaque-copy-id", endEverywhere: false },
    { provider: "codex", accountProfile: "opaque-copy-id", endEverywhere: true },
  ])
})

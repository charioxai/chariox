# Chariox Mail — Miguel's Single Sitting Checklist

Status: Updated with Miguel's 2026-12-04 decisions (D1–D7 approved; OAuth split into Sitting #1 app-password + Sitting #2 OAuth after host OAuth UI option (a) lands).

Every manual action requiring Miguel (OAuth app registrations, test accounts, sign-in/2FA/CAPTCHA/consent cards) is collected here across **two short sittings** per Miguel's 2026-12-04 decision (`(c) + (a)`):
- **Sitting #1 (~10–15 min, ready now on staging web):** App-password cells (`mail/M2-GMAIL-APPPW` with approved `arroba.fortytwo@gmail.com`, plus `mail/M1-ADD-APPPW` if iCloud/Fastmail is lent) and live `mail/M5-SEND-PERM` confirmation + standing grant + `/sudo` check. Followed unattended by `mail/M1-EVENT-AGENT`, `mail/M5-RULES`, and `mail/M1-SECRETS`.
- **Sitting #2 (~20 min, after host OAuth UI option (a) lands):** OAuth portal registrations (Part 3) + real-user OAuth cells (`mail/M2-GMAIL-OAUTH`, `mail/M2-MS-OAUTH`, `mail/M2-BLOCKED`, `mail/M2-YAHOO-OAUTH`).

---

## Part 1 — Confirmed Product Decisions (Miguel, 2026-12-04: D1–D7 all APPROVED)

All seven decisions from [docs/MAIL.md](MAIL.md) §9 and release/authority posture are **confirmed** (zero decision time in the sitting):

1. **D1 — Proton Mail:** **Confirmed out of v1** (no bundled Proton Mail Bridge; Proton users are detected and get guidance).
2. **D2 — OpenPGP:** **Confirmed deferred to post-v1** (separate milestone, M6).
3. **D3 — Fastmail OAuth:** **Confirmed deferred to post-v1** (scoped app passwords used in v1).
4. **D4 — Google restricted-scope CASA Tier 2 assessment:** **Confirmed do not start CASA now** (submit for verification, run Gmail OAuth with up to 100 test users, keep app passwords as the general path; revisit when demand passes ~100 users or Google asks).
5. **D5 — Mail-specific runtime card types:** **Confirmed keep existing registered card types only** (`popup_browser_region`, `vault_unlock`, `vault_secret_request`, `app_binding_permission`, `app_view_confirmation`, `app_view_action`, `Question`) plus in-app Mail status banners.
6. **D6 — GitHub `release` environment secrets (`CHARIOX_BUILTIN_APP_KEY`, `CHARIOX_BUILTIN_APP_TRUST`):** **Confirmed Miguel sets them himself before the first tagged release shipping `com.chariox.mail`** (not part of the sitting).
7. **D7 — `mail_send_permission_status`:** **Confirmed v1 ships advisory summary** (labelled kernel-managed, kernel remains sole enforcement authority); generic read-only kernel RPC for Apps to query their own standing grants & `/sudo` state goes in a post-stack follow-up with its own protocol number.
8. **OAuth Host UI (`(c) + (a)`):** **Confirmed two-step:** Sitting #1 runs app-password + real-agent cells; next work builds the generic host OAuth UI option (a) (kernel opens consent page in `popup_browser_region` card and hands off via `app_binding_permission` to `GrantAppAccount`), followed by Sitting #2 for the OAuth cells.

---

## Part 2 — Drill Kernel and Provider Account (no sitting time)

The sitting kernel runs on the b3 builder, built from the exact M5 head, as a host service with its own Chariox home. It is enrolled in staging before the sitting, which takes one owner enroll card, approved ahead of time. The `ma.gutierrez` Codex account reaches it by the product account copy (`CopyProviderAccountFromKernel`) from a kernel that already holds it, and one short gpt-6-luna (low) turn checks the copy. Miguel signs in to nothing. The real-agent cells (`mail/M1-EVENT-AGENT`, `mail/M5-RULES`, `mail/M5-SEND-PERM`) run on that copied account.

---

## Part 3 — OAuth App Registrations (Sitting #2, after host OAuth UI option (a) lands) (~15 min)

All client secrets are entered directly into the deployment Vault / secret store — never pasted into chat or committed to Git.

### 3.1 Google OAuth App (Gmail / Google Workspace)

- **Where:** [Google Cloud Console -> APIs & Services -> OAuth consent screen & Credentials](https://console.cloud.google.com/apis/credentials) under the Chariox Google Cloud organization.
- **Prepared consent screen copy:**
  - App name: `Chariox Mail`
  - User support email: `support@chariox.com`
  - Developer contact email: `security@chariox.com`
  - App homepage: `https://chariox.com`
  - Privacy policy URL: `https://chariox.com/privacy`
  - Terms of service URL: `https://chariox.com/terms`
  - Scope justification: *"Chariox Mail is a local-first IMAP/SMTP mail client running on the user's own kernel. Mail content and OAuth tokens remain exclusively on the user's devices and are never stored on Chariox Cloud servers. The `https://mail.google.com/` scope is required by Gmail's XOAUTH2 IMAP/SMTP endpoints so users can read, organize, draft, and send their own mail."*
- **OAuth Client configuration:**
  - Application type: `Desktop app` (supports RFC 8252 loopback `http://127.0.0.1` redirect URIs without Cloud ever receiving auth codes)
  - Scope: `https://mail.google.com/`
  - Test users (while unverified): add `arroba.fortytwo@gmail.com` (and Miguel's personal test email if desired)
- **Verification:** Click **Submit for Verification** immediately after creating the client so Google's multi-week review starts in parallel while app-password support bridges general users.
- **Store in Vault:** Record `client_id` (public) and store `client_secret` (if issued) in the deployment Vault.

### 3.2 Microsoft Entra ID App (Outlook.com / Hotmail / Live / Microsoft 365)

- **Where:** [Microsoft Entra Admin Center -> App registrations](https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade) under the Chariox tenant.
- **Configuration:**
  - Name: `Chariox Mail`
  - Supported account types: **Accounts in any organizational directory (Any Microsoft Entra ID tenant - Multitenant) and personal Microsoft accounts (e.g. Skype, Xbox)**
  - Platform: **Mobile and desktop applications** -> Redirect URI: `http://localhost/oauth/callback` (exact path matching the kernel's `http://localhost:<ephemeral>/oauth/callback` request; Entra ID ignores the ephemeral port while requiring an exact path match; public client, no client secret needed!)
  - API permissions (Delegated, Microsoft Graph / Office 365 Exchange Online):
    - `openid`, `profile`, `email`, `offline_access`
    - `https://outlook.office.com/IMAP.AccessAsUser.All`
    - `https://outlook.office.com/SMTP.Send`
  - Allow public client flows: `Yes`
- **Store:** Record `Application (client) ID` (public).

### 3.4 Handing the registrations to the sitting kernel

- The **client IDs** are public. Miguel types them into the agent's Question card (or skips the Google client ID if pasting Google's downloaded client JSON into Vault), and the agent sets `CHARIOX_OAUTH_GOOGLE_CLIENT_ID`, `CHARIOX_OAUTH_MICROSOFT_CLIENT_ID`, `CHARIOX_OAUTH_YAHOO_CLIENT_ID` (and `CHARIOX_OAUTH_AOL_CLIENT_ID` if AOL needs its own app) on the kernel and restarts it.
- A **client secret** (Google, and Yahoo if it issues one) goes only into the kernel's Vault card for `oauth-client-google` / `oauth-client-yahoo`. The kernel accepts Google's downloaded OAuth client JSON (`{"installed": {...}}` / `{"web": {...}}`), flat JSON (`{"client_id": "...", "client_secret": "..."}`), or the raw client secret alone (paired with either the companion Vault entry `oauth-client-<provider>-id` — no kernel restart required — or the public `CHARIOX_OAUTH_*_CLIENT_ID` env var). It never reads secrets from the environment.

### 3.3 Yahoo / AOL Developer App

- **Where:** [Yahoo Developer Network -> My Apps](https://developer.yahoo.com/apps/) under the Chariox developer account.
- **Configuration:**
  - App name: `Chariox Mail`
  - Homepage: `https://chariox.com`
  - Redirect URI(s): register kernel-owned custom scheme `com.chariox.mail://oauth2redirect` (intercepted directly inside the kernel browser, matching Thunderbird's pattern) and/or fixed loopback `http://127.0.0.1:43188/oauth/callback`. **Never register a Chariox Cloud HTTPS redirect URI** (Cloud must never receive provider authorization codes). If Yahoo Developer Portal rejects both kernel-owned redirect URIs and mandates a public HTTPS redirect, leave `mail/M2-YAHOO-OAUTH` marked `BLOCKED` and use Yahoo/AOL app passwords.
  - OAuth Client Type: Installed / Public (or Confidential if required by Yahoo for `mail-w`)
  - API Permissions: **Mail** -> Read/Write (`mail-w`)
- **Note:** Yahoo's OAuth app covers Yahoo Mail; confirm whether AOL requires a sibling registration on Yahoo Developer Portal or shares the same client credentials.
- **Store in Vault:** Record `client_id` and store `client_secret` in the deployment Vault.

---

## Part 4 — Test Accounts (D8 — Gmail approved; others `BLOCKED` until lent)

| Cell | Sitting | Provider / Mailbox Needed | Status | Action needed from Miguel |
|---|---|---|---|---|
| `mail/M2-GMAIL-APPPW` & `mail/M2-GMAIL-OAUTH` | Sitting #1 (app-pw) & Sitting #2 (OAuth) | **Gmail:** `arroba.fortytwo@gmail.com` | **APPROVED** | Confirm 2-Step Verification is enabled so `mail/M2-GMAIL-APPPW` can mint an app password; answer consent/2FA cards. |
| `mail/M1-ADD-APPPW` | Sitting #1 (or `BLOCKED` until lent) | **iCloud Mail** (Apple Account with 2FA) **or Fastmail** | **BLOCKED (D8: mailbox not lent)** | Lend a test iCloud Apple Account (or Fastmail account) for non-Gmail app-password onboarding. |
| `mail/M2-MS-OAUTH` (personal) | Sitting #2 | **Outlook.com** personal mailbox | **BLOCKED (D8: mailbox not lent)** | Lend an existing test Outlook.com mailbox (or approve creating `chariox.mailtest@outlook.com`). |
| `mail/M2-MS-OAUTH` (org) | Sitting #2 | **Microsoft 365 (IMAP allowed)** mailbox | **BLOCKED (D8: mailbox not lent)** | Lend a test M365 mailbox with IMAP enabled. |
| `mail/M2-BLOCKED` | Sitting #2 | **Microsoft 365 (IMAP disabled)** mailbox | **BLOCKED (D8: mailbox not lent)** | Disable IMAP on one M365 test mailbox (or lend a tenant mailbox with IMAP disabled). |
| `mail/M2-YAHOO-OAUTH` (Yahoo) | Sitting #2 | **Yahoo Mail** mailbox | **BLOCKED (D8: mailbox not lent)** | Lend a Yahoo test mailbox (only needed if Yahoo portal accepts kernel-owned redirect; otherwise app password). |
| `mail/M2-YAHOO-OAUTH` (AOL) | Sitting #2 | **AOL Mail** mailbox | **BLOCKED (D8: mailbox not lent)** | Lend an AOL test mailbox. |

---

## Part 5 — Live Card Runs

### Sitting #1 — App-Password + Real-Agent Cells (ready now on staging web, ~10–15 min)

| Order | Cell | Status | Card(s) Miguel will see | Expected outcome |
|---|---|---|---|---|
| 1 | `mail/M2-GMAIL-APPPW` | **READY** (`arroba.fortytwo@gmail.com`) | Gmail sign-in + 2FA (`popup_browser_region`) + `app_binding_permission` | Agent creates Gmail app password, stores in Vault, owner approves binding, syncs & sends |
| 2 | `mail/M1-ADD-APPPW` | **BLOCKED** until iCloud or Fastmail lent | iCloud (or Fastmail) sign-in + 2FA (`popup_browser_region`) + `app_binding_permission` | Agent creates app password, stores in Vault, owner approves binding, syncs mailbox |
| 3 | `mail/M5-SEND-PERM` | **READY** (`arroba.fortytwo@gmail.com`) | One `app_view_confirmation` send preview card (full envelope incl. Bcc + body; Cancel/Confirm), then owner grants `GrantAppStanding(send_message, account)`, plus live `/sudo` check | Upgrades `PASS (stand-in)` -> `PASS` |
| 4 | `mail/M1-EVENT-AGENT` | **READY** (unattended after #1) | None (runs with copied `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 5 | `mail/M5-RULES` | **READY** (unattended after #1) | None (runs with copied `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 6 | `mail/M1-SECRETS` | **READY** (unattended after #1–#5) | None (recursive grep of sitting kernel home excluding encrypted Vault) | Zero tokens/passwords outside encrypted Vault |

### Sitting #2 — OAuth Cells (after host OAuth UI option (a) lands, ~15–20 min)

| Order | Cell | Card(s) Miguel will see | Expected outcome |
|---|---|---|---|
| 1 | Part 3 portals | Google Cloud Console, Microsoft Entra, Yahoo Developer Network | Public client IDs + Vault client secret (Google downloaded JSON or raw secret) |
| 2 | `mail/M2-GMAIL-OAUTH` | Google unverified app warning ("Advanced -> Continue") + consent (`popup_browser_region`) + `app_binding_permission` | OAuth refresh token in Vault via loopback PKCE; owner approves binding; IMAP/SMTP XOAUTH2 works |
| 3 | `mail/M2-MS-OAUTH` | Outlook.com consent, then M365 consent (`popup_browser_region`) + `app_binding_permission` | OAuth tokens in Vault via `http://localhost:<port>/oauth/callback`; IMAP/SMTP XOAUTH2 + refresh works (`BLOCKED` until mailboxes lent) |
| 4 | `mail/M2-BLOCKED` | M365 IMAP-blocked test account consent (`popup_browser_region`) + agent `Question` card | Clear in-app Mail guidance panel; zero raw error text (`BLOCKED` until mailbox lent) |
| 5 | `mail/M2-YAHOO-OAUTH` | Yahoo consent, then AOL consent (`popup_browser_region`) + `app_binding_permission` | OAuth tokens in Vault via verified kernel-owned redirect, or `BLOCKED` -> app password if portal rejects redirect (`BLOCKED` until mailboxes lent) |

## Additional Release & Design Decisions (Confirmed 2026-12-04)

1. **D6 — GitHub `release` environment secrets for built-in Mail packaging (M1):** **Confirmed** — Miguel sets `CHARIOX_BUILTIN_APP_KEY` (secret) and `CHARIOX_BUILTIN_APP_TRUST` (variable) himself before the first tagged release shipping `com.chariox.mail`.
2. **D7 — `mail_send_permission_status` authority posture (M5):** **Confirmed** — v1 ships advisory summary (kernel remains sole enforcement authority); add a generic read-only kernel RPC for Apps to query their own standing grants & `/sudo` state as a post-stack follow-up with its own protocol number.

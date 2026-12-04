# Chariox Mail — Miguel's Single Sitting Checklist

Status: Prepared alongside M0–M5 implementation. Do **not** run until all non-sitting cells across M1–M5 are `PASS` and review-clean.

Every manual action requiring Miguel (decisions, OAuth app registrations, test accounts, sign-in/2FA/CAPTCHA/consent cards, and drill provider login) is collected here so all `BLOCKED (sitting)` cells can be completed in one uninterrupted session.

Estimated total sitting time: **about 35 minutes**, with the decisions of Part 1 answered beforehand through the coordinator (Google's asynchronous verification review starts during the sitting and is not counted).

---

## Part 1 — Confirm or Reverse Decisions Taken During Implementation (answered before the sitting)

Review [docs/MAIL.md](MAIL.md) §9:

1. **Proton Mail:** Recommended & implemented as **out of v1** (no bundled Proton Mail Bridge). Keep out, or schedule Bridge support for a follow-up?
2. **OpenPGP:** Recommended & implemented as **deferred to post-v1**. Keep deferred, or prioritize M6 OpenPGP?
3. **Fastmail OAuth:** Recommended & implemented as **deferred to post-v1** (scoped app passwords used in v1; partner registration required for Fastmail OAuth). Keep deferred, or apply for a Fastmail OAuth partner client?
4. **Google restricted-scope CASA Tier 2 security assessment:** Google requires a paid annual third-party security assessment for apps requesting `https://mail.google.com/` beyond 100 test users (even when mail stays on user kernels). Confirm whether to initiate the CASA assessment when Google requests it during verification, or keep Gmail on app passwords for general users beyond the 100-user OAuth test cap.
5. **Dedicated Mail runtime card types (optional):** M1–M5 reuse only existing registered card types (`popup_browser_region`, `vault_unlock`, `vault_secret_request`, `app_binding_permission`, `app_view_confirmation`, `app_view_action`, `Question`) plus in-app Mail status banners. Confirm whether any Mail-specific card types should be proposed for `docs/runtime-card-types.json` + `docs/card-decisions.json` in a follow-up, or stay with existing types.

---

## Part 2 — Drill Kernel and Provider Account (no sitting time)

The sitting kernel runs on the b3 builder, built from the exact M5 head, as a host service with its own Chariox home. It is enrolled in staging before the sitting, which takes one owner enroll card, approved ahead of time. The `ma.gutierrez` Codex account reaches it by the product account copy (`CopyProviderAccountFromKernel`) from a kernel that already holds it, and one short gpt-6-luna (low) turn checks the copy. Miguel signs in to nothing. The real-agent cells (`mail/M1-EVENT-AGENT`, `mail/M5-RULES`, `mail/M5-SEND-PERM`) run on that copied account.

---

## Part 3 — OAuth App Registrations (row 859, GO given) (~20 min)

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
- A **client secret** (Google, and Yahoo if it issues one) goes only into the kernel's Vault card for `oauth-client-google` / `oauth-client-yahoo`. The kernel accepts Google's downloaded OAuth client JSON (`{"installed": {...}}` / `{"web": {...}}`), flat JSON (`{"client_id": "...", "client_secret": "..."}`), or the raw client secret alone (paired with the public `CHARIOX_OAUTH_*_CLIENT_ID` env var). It never reads secrets from the environment.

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

## Part 4 — Test Accounts (~10 min)

| Provider | Account status | Action needed from Miguel |
|---|---|---|
| **Gmail** | `arroba.fortytwo@gmail.com` **APPROVED** | Confirm 2-Step Verification is enabled so `mail/M2-GMAIL-APPPW` can mint an app password; answer consent/2FA cards in Part 5. |
| **Outlook.com** | Needed | Lend an existing test Outlook.com account or approve creating `chariox.mailtest@outlook.com`. |
| **Microsoft 365 (IMAP allowed)** | Needed | Lend a test M365 mailbox (or create in Chariox M365 tenant). |
| **Microsoft 365 (IMAP blocked)** | Needed | Disable IMAP on one M365 test mailbox (or use a tenant with IMAP disabled) for `mail/M2-BLOCKED`. |
| **Yahoo Mail** | Needed | Lend or approve creating a Yahoo test mailbox. |
| **AOL Mail** | Needed | Lend or approve creating an AOL test mailbox. |
| **iCloud Mail** | Needed | Lend a test Apple Account or approve creating one (for `mail/M1-ADD-APPPW` with Apple 2FA card). |
| **Fastmail** | Needed (or iCloud suffices for `M1-ADD-APPPW`) | Optional if iCloud covers `M1-ADD-APPPW`; otherwise lend a Fastmail test account. |

---

## Part 5 — Live Card Run for `BLOCKED (sitting)` Cells (~15 min)

Once Parts 2–4 are ready, the Mail agent runs all blocked cells sequentially on the sitting kernel. Miguel only taps the Chariox person cards as they appear in the Notification Center / Room:

| Order | Cell | Card(s) Miguel will see | Expected outcome |
|---|---|---|---|
| 1 | `mail/M1-ADD-APPPW` | iCloud (or Fastmail) sign-in + 2FA (`popup_browser_region`) + `app_binding_permission` | Agent creates app password, stores in Vault, owner approves binding, syncs mailbox |
| 2 | `mail/M2-GMAIL-APPPW` | `arroba.fortytwo@gmail.com` sign-in + 2FA (`popup_browser_region`) + `app_binding_permission` | Agent creates Gmail app password, stores in Vault, owner approves binding, syncs & sends |
| 3 | `mail/M2-GMAIL-OAUTH` | Google unverified app warning ("Advanced -> Continue") + consent (`popup_browser_region`) + `app_binding_permission` | OAuth refresh token in Vault via loopback PKCE; owner approves binding; IMAP/SMTP XOAUTH2 works |
| 4 | `mail/M2-MS-OAUTH` | Outlook.com consent, then M365 consent (`popup_browser_region`) + `app_binding_permission` | OAuth tokens in Vault via `http://localhost:<port>/oauth/callback` (registered `http://localhost/oauth/callback`) loopback PKCE; owner approves binding; IMAP/SMTP XOAUTH2 + refresh works |
| 5 | `mail/M2-BLOCKED` | M365 IMAP-blocked test account consent (`popup_browser_region`) + agent `Question` card | Clear in-app Mail guidance panel (and registered `Question` card during agent setup); zero raw IMAP/OAuth error text; zero unregistered card types |
| 6 | `mail/M2-YAHOO-OAUTH` | Yahoo consent, then AOL consent (`popup_browser_region`) + `app_binding_permission` | OAuth tokens in Vault via verified kernel-owned redirect; IMAP/SMTP XOAUTH2 works (or explicitly `BLOCKED` -> app password if portal rejects kernel-owned redirects) |
| 7 | `mail/M1-EVENT-AGENT` | None (re-run with real `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 8 | `mail/M5-RULES` | None (re-run with real `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 9 | `mail/M5-SEND-PERM` | One `app_view_confirmation` send preview card (full envelope incl. Bcc + body; Cancel/Confirm), then owner grants `GrantAppStanding(send_message, account)`, plus live `/sudo` check | Upgrades `PASS (stand-in)` -> `PASS` |
| 10 | `mail/M1-SECRETS` | None (final recursive grep of drill kernel home after all real accounts) | Zero tokens/passwords found outside encrypted `vault.db` |

## Additional Release & Design Decisions Ready for Miguel

1. **GitHub `release` environment secrets for built-in Mail packaging (M1):**
   - Configure `CHARIOX_BUILTIN_APP_KEY` (secret: Ed25519 private signing key) and `CHARIOX_BUILTIN_APP_TRUST` (variable: trusted publisher root JSON) in the GitHub `release` environment before dispatching the first tagged release shipping `com.chariox.mail`.
2. **`mail_send_permission_status` authority posture (M5):**
   - Currently implemented as an **advisory summary** of caller-supplied grants & `/sudo` state while the kernel remains the sole enforcement authority for `GrantAppStanding(send_message)` and live `/sudo`.
   - Open decision for Miguel: keep `mail_send_permission_status` advisory, or add a generic read-only kernel broker RPC so any App can query its own active standing grants & `/sudo` posture directly.

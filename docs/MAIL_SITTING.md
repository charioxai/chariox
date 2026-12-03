# Chariox Mail — Miguel's Single Sitting Checklist

Status: Prepared alongside M0–M5 implementation. Do **not** run until all non-sitting cells across M1–M5 are `PASS` and review-clean.

Every manual action requiring Miguel (decisions, OAuth app registrations, test accounts, sign-in/2FA/CAPTCHA/consent cards, and drill provider login) is collected here so all `BLOCKED (sitting)` cells can be completed in one uninterrupted session.

Estimated total sitting time: **~45–60 minutes** (excluding Google's asynchronous verification review, which starts during this sitting).

---

## Part 1 — Confirm or Reverse Decisions Taken During Implementation (~5 min)

Review [docs/MAIL.md](MAIL.md) §9:

1. **Proton Mail:** Recommended & implemented as **out of v1** (no bundled Proton Mail Bridge). Keep out, or schedule Bridge support for a follow-up?
2. **OpenPGP:** Recommended & implemented as **deferred to post-v1**. Keep deferred, or prioritize M6 OpenPGP?
3. **Google restricted-scope CASA Tier 2 security assessment:** Google requires a paid annual third-party security assessment for apps requesting `https://mail.google.com/` beyond 100 test users (even when mail stays on user kernels). Confirm whether to initiate the CASA assessment when Google requests it during verification, or keep Gmail on app passwords for general users beyond the 100-user OAuth test cap.

---

## Part 2 — Drill Provider Login (~2 min)

Needed to re-run `PASS (stand-in)` agent cells (`mail/M1-EVENT-AGENT`, `mail/M5-RULES`, `mail/M5-SEND-PERM`, and agent-driven onboarding cells) with a real provider agent:

| Step | What Miguel does | Where | Prepared inputs |
|---|---|---|---|
| 2.1 | Sign in the `ma.gutierrez` Codex account on the drill kernel via Chariox's provider login card | Chariox web UI -> Provider Accounts on the active drill boat | Kernel already booted and enrolled by the Mail agent |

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
  - Platform: **Mobile and desktop applications** -> Redirect URI: `http://localhost` (loopback PKCE, public client; no client secret needed!)
  - API permissions (Delegated, Microsoft Graph / Office 365 Exchange Online):
    - `openid`, `profile`, `email`, `offline_access`
    - `https://outlook.office.com/IMAP.AccessAsUser.All`
    - `https://outlook.office.com/SMTP.Send`
  - Allow public client flows: `Yes`
- **Store:** Record `Application (client) ID` (public).

### 3.3 Yahoo / AOL Developer App

- **Where:** [Yahoo Developer Network -> My Apps](https://developer.yahoo.com/apps/) under the Chariox developer account.
- **Configuration:**
  - App name: `Chariox Mail`
  - Homepage: `https://chariox.com`
  - Redirect URI(s): `http://127.0.0.1/oauth/callback` (and `https://app.chariox.com/oauth/mail/callback` if Yahoo requires HTTPS redirect — agent will confirm during registration)
  - OAuth Client Type: Confidential or Public (per Yahoo portal allowance for `mail-w`)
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

Once Parts 2–4 are ready, the Mail agent runs all blocked cells sequentially on the live drill boat. Miguel only taps the Chariox person cards as they appear in the Notification Center / Room:

| Order | Cell | Card(s) Miguel will see | Expected outcome |
|---|---|---|---|
| 1 | `mail/M1-ADD-APPPW` | iCloud (or Fastmail) sign-in + 2FA card | Agent creates app password, stores in Vault, syncs mailbox |
| 2 | `mail/M2-GMAIL-APPPW` | `arroba.fortytwo@gmail.com` sign-in + 2FA card | Agent creates Gmail app password, stores in Vault, syncs & sends |
| 3 | `mail/M2-GMAIL-OAUTH` | Google unverified app warning ("Advanced -> Continue") + consent card | OAuth refresh token in Vault; IMAP/SMTP XOAUTH2 works |
| 4 | `mail/M2-MS-OAUTH` | Outlook.com consent card, then M365 consent card | OAuth tokens in Vault; IMAP/SMTP XOAUTH2 + refresh works |
| 5 | `mail/M2-BLOCKED` | M365 IMAP-blocked test account consent card | Clear Chariox guidance card ("Your organization has disabled IMAP"); zero raw error text |
| 6 | `mail/M2-YAHOO-OAUTH` | Yahoo consent card, then AOL consent card | OAuth tokens in Vault; IMAP/SMTP XOAUTH2 works |
| 7 | `mail/M1-EVENT-AGENT` | None (re-run with real `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 8 | `mail/M5-RULES` | None (re-run with real `ma.gutierrez` Codex agent) | Upgrades `PASS (stand-in)` -> `PASS` |
| 9 | `mail/M5-SEND-PERM` | One `person_confirmed` send preview card (Cancel/Confirm), then owner grants standing permission | Upgrades `PASS (stand-in)` -> `PASS` |
| 10 | `mail/M1-SECRETS` | None (final recursive grep of drill kernel home after all real accounts) | Zero tokens/passwords found outside encrypted `vault.db` |

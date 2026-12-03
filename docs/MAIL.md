# Chariox Mail — Technical Design Note (M0)

Status: M0 design specification (area M, queue rows 856–859).
Companion documents:
- [MAIL_PARITY.md](MAIL_PARITY.md) — feature-by-feature parity inventory derived from `thunderbird/thunderbird-android` (`a58f69a1`).
- [MAIL_SITTING.md](MAIL_SITTING.md) — single-sitting checklist for Miguel's manual steps (OAuth registrations, test accounts, sign-in/2FA cards, open decisions).

## 1. Architectural Principles

1. **Built-in Chariox App, not kernel mail code.** The mail engine is a signed Apps v2 package (`com.chariox.mail`) shipped preinstalled with every kernel. Mail parsing, IMAP/SMTP synchronization, threading, and local search live inside the App; the kernel never parses MIME or speaks IMAP/SMTP.
2. **General kernel services only.** Every capability the Mail App needs that other Apps will also need is added to the kernel as a general Apps v2 service:
   - brokered outbound TCP/TLS + DNS SRV with kernel-side Vault secret injection;
   - Vault-held OAuth 2.0 token refresh & account-scoped secret bindings;
   - account-scoped standing permissions (`StandingClass::SendMessage`);
   - preinstalled built-in App activation through the standard v2 lifecycle;
   - typed App outgoing events flowing through the existing Notification Center and agent-trigger path.
3. **One engine, shared mailboxes.** The person's UI view and subscribed Room agents read and act on the same local SQLite store inside the Mail App installation. Cloud never proxies or stores mail content or mail credentials.
4. **Strict secret isolation.** OAuth refresh tokens, OAuth client secrets, and app passwords live exclusively in the Chariox Encrypted Vault (`CharioxEncryptedCredentialVaultStore`). Zero secret material is ever written to logs, App SQLite data, Room transcripts, or model context.
5. **Human gate on outbound mail.** By default an agent drafts and the person sends (`person_confirmed` action with kernel-rendered preview card). An agent can send autonomously only when the owner has explicitly granted a per-account standing send permission.

## 2. System Topology

```
┌─────────────────────────────────────────────────────────────────────────┐
│ Web / Desktop / Phone Client (Cloud new shell c#923 + c#928)            │
│  ┌──────────────────────────────┐   ┌────────────────────────────────┐  │
│  │ Mail App View (iframe)       │   │ Room / Agents Panel / Inbox    │  │
│  │ via app-view-host (#1907)    │   │ Person cards & transcripts     │  │
│  └──────────────┬───────────────┘   └───────────────┬────────────────┘  │
└─────────────────┼───────────────────────────────────┼───────────────────┘
                  │ E2EE relay / local WS (existing kernel protocol)
┌─────────────────▼───────────────────────────────────▼───────────────────┐
│ Chariox Kernel (runtime authority)                                      │
│  ├─ Built-in App Loader (activates signed com.chariox.mail v2 package)  │
│  ├─ App Backend Broker                                                  │
│  │   ├─ tcp / tls / dns_srv broker (host/port policy + write_secret)    │
│  │   ├─ Vault OAuth & Secret Service (refresh + scrub + account bind)   │
│  │   ├─ Standing Permission & Confirmation Gate (APP-CONFIRM-01)        │
│  │   └─ App Event Pump -> Notification Center & Agent Triggers          │
│  ├─ Kernel Browser (OAuth consent / app-password setup + person cards)  │
│  └─ Contained Node.js LTS Worker (PR #1906, seccomp/Landlock/Seatbelt)  │
│      └─ com.chariox.mail backend                                        │
│          ├─ Autoconfig (ISPDB + HTTPS + MX + Autodiscover + SRV)        │
│          ├─ IMAP Sync & IDLE (imapflow over brokered TLS Duplex socket) │
│          ├─ SMTP Sender & Outbox (nodemailer over brokered TLS socket)  │
│          ├─ MIME Parser (mailparser) & JWZ Threading                    │
│          └─ Per-account SQLite + FTS5 (node:sqlite in installation data)│
└─────────────────────────────────────────────────────────────────────────┘
```

## 3. General Kernel Services (Reusable Across Apps)

### 3.1 Brokered TCP/TLS & DNS SRV (`capabilities.tcp`)

PR #1906 (`packages/app-node-worker`) enforces default-deny OS containment (seccomp + Landlock on Linux, Seatbelt on macOS): outbound `socket`/`connect` syscalls are blocked inside the worker. Rather than weakening containment, the kernel broker exposes a general stream capability for any v2 App declaring `capabilities.tcp` (`RequiredFeature::TcpTls`, broker contract `1.2.0`):

- **Manifest declaration (`capabilities.tcp`):**
  ```json
  {
    "tcp": {
      "allowedPorts": [143, 465, 587, 993],
      "allowDynamicHosts": true,
      "dnsSrvPrefixes": ["_imaps._tcp", "_imap._tcp", "_submissions._tcp", "_submission._tcp"],
      "requireTls": true,
      "allowStartTls": true
    }
  }
  ```
  `AuthoritySet` includes these atoms so installation/updates surface them cleanly and require re-approval if expanded.
- **Security policy enforced in the kernel:**
  - Blocks loopback (`127.0.0.0/8`, `::1`), link-local (`169.254.0.0/16`, `fe80::/10`), RFC 1918 private ranges, and cloud metadata IPs after DNS resolution (DNS-rebinding safe). An explicit kernel drill/dev override (`CHARIOX_APP_TCP_ALLOW_LOOPBACK=1` or test policy) permits loopback self-hosted mail servers during automated drills without changing production defaults.
  - Enforces TLS 1.2+ with system root CAs (`rustls` + `webpki-roots` / native certs). Direct TLS (993/465) connects with TLS immediately; STARTTLS (143/587) permits only plaintext greeting/capability/STARTTLS exchange before upgrading the same kernel socket via `tcp.upgrade_tls`, and refuses `tcp.write_secret` until TLS is active.
  - Bounds concurrent open streams per installation (default 32 — enough for multi-account IDLE + active fetch/SMTP) and frame sizes (1 MiB wire frame limit).
- **Broker wire calls (FD3):**
  - `tcp.connect { host, port, tls, sni?, timeoutMs? } -> { streamId, peerCertFingerprint }`
  - `tcp.upgrade_tls { streamId, sni } -> { peerCertFingerprint }`
  - `tcp.write { streamId, dataBase64 }`
  - `tcp.write_secret { streamId, accountLabel, encoding, template }` — **kernel-side secret injection** (section 3.2)
  - `tcp.read { streamId, maxBytes?, timeoutMs? } -> { dataBase64, eof }`
  - `tcp.close { streamId }`
  - `dns.resolve_srv { name } -> { records: [{ priority, weight, port, target }] }`
  - `dns.resolve_mx { domain } -> { records: [{ priority, exchange }] }`

### 3.2 Vault-Held OAuth & Secret Injection Service

Building on `CharioxEncryptedCredentialVaultStore` (M26), `GrantAppAccount` (`docs/APPS_V2_CONTRACTS.md` §10), and `room_secret_observations.scrub`:

- **Credential kinds stored in Vault** (never in App SQLite or config):
  1. `app_password` — username + password bound to an App installation account label and allowed IMAP/SMTP hostnames.
  2. `oauth2` — provider id, client id, token endpoint, scopes, refresh token, and cached short-lived access token + expiry.
- **Zero-secret worker authentication (`tcp.write_secret`):**
  - Requires an active TLS stream (`tls == true` or post-`upgrade_tls`) whose verified peer host matches the bound account's allowed hosts.
  - For `app_password`: the worker sends a structured auth template (e.g., IMAP `LOGIN` / `AUTHENTICATE PLAIN`, SMTP `AUTH PLAIN` / `AUTH LOGIN`) with `${username}` and `${secret}` placeholders; the kernel resolves the Vault secret, encodes it (`plain` or `base64_sasl_plain` / `imap_quoted`), writes directly to the TLS socket, and registers the secret with the scrubber so no echoed bytes or errors leak it back to the worker.
  - For `oauth2`: the kernel checks the cached access token; if missing or within 120 s of expiry, the kernel performs the HTTPS `grant_type=refresh_token` exchange directly (using deployment client credentials if confidential, or public PKCE client id), updates the Vault if the refresh token rotated, and injects the fresh SASL `XOAUTH2` payload (`base64("user=" + user + "\x01auth=Bearer " + accessToken + "\x01\x01")`) directly onto the TLS stream via `tcp.write_secret`.
  - Refresh tokens never leave the kernel process. Even access tokens and app passwords stay outside the Node worker heap, logs, and SQLite.
  - If the Vault is locked when a sync/send runs, the kernel raises the standard M26 `Unlock Chariox Vault` `RuntimeInteraction` card and resumes once unlocked.
  - If an OAuth refresh returns `invalid_grant` (revoked/expired), the kernel marks the binding `reauth_required` and emits a typed `reauth_required` status so the UI/Notification Center surfaces one clear re-sign-in card (no raw OAuth error JSON).

### 3.3 Account-Scoped Standing Permissions (`StandingClass::SendMessage`)

`docs/APPS_V2_CONTRACTS.md` §1 and §9 already implement owner-only standing permissions (`GrantAppStanding`, `RevokeAppStanding`, `ListAppStanding`, `/app standing grant|list|revoke`) with expiry and usage counting, currently scoped to GitHub repositories (`repo: owner/name`, `StandingClass::{Merge, Close, DeleteBranch, Review}`).

In M5 (or M1 schema prep), we generalize this cleanly for any account-scoped App:
- Add `StandingClass::SendMessage` (`"send_message"`).
- Allow `standing.repo` in `UiActionDeclaration` and `GrantAppStandingRequest.repo` to be optional when `standing.account` is present (an account-scoped standing permission covers `(owner, installation_id, account, class)`).
- Existing repo-scoped classes (`merge`, `close`, `delete_branch`, `review`) keep requiring `repo`.
- Revoking or rebinding the account's Vault entry automatically invalidates its standing send permission (matching §9's invariant).

### 3.4 Preinstalled Built-in App Lifecycle

Every kernel ships `com.chariox.mail` preinstalled:
- The signed v2 `.chariox-app` bundle (built from `apps/mail/` in this repo) is packaged alongside the kernel binary (embedded or installed in the kernel's `builtin-apps/` share dir and verified against the pinned Chariox first-party publisher key).
- On kernel boot (and on new owner profile initialization), `BuiltInAppBootstrapper` checks if `com.chariox.mail` is already installed for the owner:
  - If absent, activates it through the normal v2 release-store + installation path with pre-approved first-party built-in capabilities (no install wizard needed on first run).
  - If an older built-in version is installed on the `release` channel, runs forward migrations and activates the newer built-in release without losing local SQLite data or Vault bindings.
  - A `dev` channel push in a Room still overrides it in that Room for development, per `docs/APPS_V2_CONTRACTS.md` §3.

### 3.5 Incoming Mail Events -> Notification Center & Agent Triggers

Mail uses the single existing notification path (`docs/NOTIFICATION_CENTER_PLAN.md` §2, §6.1a, §6.2; `docs/EVENT_TRIGGER_PROTOCOL.md`):
- `com.chariox.mail` declares outgoing event `mail.received` (version 1) in `schemas/events.json`, with 4 source-declared options (matching the §6.2 maximum of 4):
  1. `account` (`text`) — account email/id
  2. `folder` (`text`) — folder role or name (e.g. `INBOX`)
  3. `from_domain` (`text`) — normalized sender domain
  4. `is_important` (`boolean`) — server importance/VIP flag
- When IDLE or polling detects a newly synced message (not during initial historical backfill), the worker emits `events.emit` with deterministic `occurrenceId = sha256(accountId, folderUidValidity, uid)` so restarts or duplicate IDLE notifications never fire twice.
- `WorkflowOutputPayload.data` carries only those 4 declared option fields; `message` carries the one-line summary (`"<Sender>: <Subject>"`). Full body stays in Mail SQLite and is read by subscribed agents via `mail.read` after reading the occurrence from `chariox.events.inbox`.
- Agents subscribe via `chariox.notification.subscribe` (with `prompt`, optional `options`, `mode: queue|steer`). People subscribe via Notification Center (`SubscribePerson`). Both survive kernel restarts.

## 4. Mail Engine Design (`apps/mail/`)

### 4.1 Runtime & Libraries

- **Runtime:** `runtime.engine: "node"`, Node.js 24 LTS contained worker (PR #1906), `packages/app-sdk-js`.
- **Dependencies (per plan §3, permissive OSS licenses):**
  - `imapflow` (MIT) — IMAP4rev1/rev2 client supporting IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, `X-GM-EXT-1`. Connected via a thin `BrokerDuplexSocket` wrapping `broker.tcp.*` and custom auth hook calling `broker.tcp.write_secret`.
  - `nodemailer` (MIT-0) — MIME message composer & SMTP client, connected via a custom transport wrapping `broker.tcp.*` + `broker.tcp.write_secret`.
  - `mailparser` (MIT) — streaming RFC 5322 / MIME parser with HTML/text/attachment/CID extraction.
  - `node:sqlite` (`DatabaseSync`, built into Node 24 LTS) — zero native addons; stores per-account cache under the installation's writable `data/` directory.

### 4.2 Local SQLite Schema (`data/mail.db`)

WAL mode, single SQLite database per installation with strict `account_id` partitioning and schema migrations (`PRAGMA user_version`):
- `accounts` — `id`, `email`, `display_name`, `color`, `avatar_json`, `imap_config_json`, `smtp_config_json`, `auth_kind` (`app_password` | `oauth2`), `vault_account_label`, `provider_id`, `sync_settings_json`, `delete_policy_json`, `status`, `last_error_code`, `created_at_ms`. (Zero secrets stored here.)
- `identities` — `id`, `account_id`, `name`, `email`, `reply_to`, `signature_text`, `signature_html`, `signature_position`, `is_default`.
- `folders` — `id`, `account_id`, `path`, `delimiter`, `special_use` (`inbox|archive|drafts|sent|spam|trash|all`), `uid_validity`, `uid_next`, `highest_modseq`, `sync_enabled`, `push_enabled`, `notify_enabled`, `in_top_group`, `visible`, `unread_count`, `total_count`.
- `messages` — `id`, `account_id`, `folder_id`, `uid`, `modseq`, `message_id`, `in_reply_to`, `references_json`, `thread_id`, `gm_msgid`, `gm_thrid`, `subject`, `from_json`, `to_json`, `cc_json`, `bcc_json`, `date_ms`, `arrival_ms`, `snippet`, `flags_json` (`\Seen`, `\Flagged`, `\Answered`, `\Draft`, `\Deleted`), `labels_json`, `has_attachments`, `size_bytes`, `body_fetched`, `list_unsubscribe_json`.
- `message_bodies` — `message_id`, `text_body`, `html_body`, `raw_headers`, `fetched_at_ms` (populated on demand; evicted LRU if cache exceeds configured cap).
- `attachments` — `id`, `message_id`, `part_id`, `filename`, `content_type`, `size_bytes`, `content_id`, `is_inline`, `local_blob_path` (downloaded on open into `data/blobs/`).
- `messages_fts` — SQLite FTS5 virtual table indexing `subject`, `from_text`, `to_text`, `snippet`, `text_body`, `attachment_names`.
- `outbox` — `id`, `account_id`, `identity_id`, `draft_json`, `attachments_json`, `send_after_ms`, `status` (`queued|sending|sent|failed`), `attempts`, `last_error_code`, `created_at_ms`.
- `pending_ops` — offline mutation journal (`mark_read`, `flag`, `move`, `copy`, `delete`, `label`, `expunge`) replayed on reconnect; also stores inverse metadata for Undo.
- `remote_image_allowlist` — `(account_id, sender_address, allowed_at_ms)` for per-sender remote image approval.
- `preferences` — general display/interaction/notification/privacy settings JSON.

### 4.3 Sync, IDLE & Reconnect Semantics

1. **Initial sync per folder:** `SELECT` folder -> record `uidValidity`, `uidNext`, `highestModseq` -> fetch last `local_folder_size` (default 250) headers + `BODYSTRUCTURE` + snippet (`BODY.PEEK[TEXT]<0.512>`). Initial backfill suppresses `mail.received` notifications.
2. **Incremental sync & restart recovery:**
   - If `uidValidity` matches and server supports `CONDSTORE`/`QRESYNC`: fetch changed flags via `CHANGEDSINCE highestModseq` + new messages `UID uidNext:*`.
   - If `CONDSTORE` is absent: fetch new messages `UID uidNext:*` and reconcile flags for the synced window.
   - If `uidValidity` changed: invalidate folder cache and resync that folder cleanly.
   - A kernel restart reopens SQLite, reads saved `uidValidity`/`uidNext`/`highestModseq`, reconnects IDLE, and fetches only deltas — never a full resync (`mail/M1-SYNC-PUSH`).
3. **Real-time push:** Maintain `imapflow` IDLE on up to `max_push_folders` (default 5: INBOX first, then user-enabled push folders). Re-issue IDLE every 24 minutes (before RFC 2177's 29-minute timeout). Exponential backoff (2s -> 5s -> 15s -> 60s) on transient disconnects.
4. **Polling fallback:** Register kernel `schedule.set` wakes for folders configured with polling or servers lacking IDLE.
5. **Two-way flag & folder sync:** Local actions update SQLite optimistically, append to `pending_ops`, push to IMAP immediately when online, and reconcile server-side changes via IDLE `EXISTS`/`EXPUNGE`/`FLAGS` updates.

### 4.4 Autoconfig Pipeline (`mail/M1-AUTOCONFIG`)

Follows Thunderbird for Android's `PriorityParallelRunner` order (matching `feature/autodiscovery`):
1. **Bundled Thunderbird ISPDB** (JSON snapshot built from Mozilla ISPDB XMLs, refreshed at release time) — instant, zero network latency, covers Gmail, Outlook/Hotmail/Live/Office365, Yahoo, AOL, iCloud, Fastmail, GMX, WEB.DE, mail.com, Zoho, and ~1,000+ global providers.
2. **Provider HTTPS Autoconfig** (via brokered `http.fetch`):
   - `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<email>`
   - `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`
3. **MX-domain ISPDB + Autoconfig:** resolve `MX` for `<domain>` via `broker.dns.resolve_mx`, extract base domain (e.g. `aspmx.l.google.com` -> `google.com` / `gmail.com`, `*.mail.protection.outlook.com` -> `outlook.com`), and look up ISPDB/autoconfig for the MX host domain. This auto-detects custom-domain Google Workspace, M365, Fastmail, and Zoho accounts with zero typing.
4. **Microsoft Autodiscover** (`https://autodiscover.<domain>/autodiscover/autodiscover.xml` / `https://<domain>/autodiscover/autodiscover.xml` when MX or domain hints Exchange/M365).
5. **DNS SRV (RFC 6186)** via `broker.dns.resolve_srv`:
   - `_imaps._tcp.<domain>` (preferred) -> fallback `_imap._tcp.<domain>`
   - `_submissions._tcp.<domain>` (preferred) -> fallback `_submission._tcp.<domain>`
6. **Manual entry:** shown only if steps 1–5 fail or user explicitly chooses manual edit.

### 4.5 Provider Sign-in Matrix & OAuth Endpoints

OAuth endpoints and scopes verified against `thunderbird-android`'s `TbOAuthConfigurationFactory.kt`:

| Provider | IMAP / SMTP | Auth route | OAuth endpoints / scopes (Chariox registered apps) | Notes |
|---|---|---|---|---|
| **Gmail / Google Workspace** | `imap.gmail.com:993` / `smtp.gmail.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://accounts.google.com/o/oauth2/v2/auth`<br>Token: `https://oauth2.googleapis.com/token`<br>Scope: `https://mail.google.com/` | Unverified Google app at M2 (warning screen, <=100 test users); restricted-scope verification started at sitting. App password (2SV required) bridges all users until verification passes. `X-GM-EXT-1` enabled. |
| **Outlook.com / Hotmail / Live / Microsoft 365** | `outlook.office365.com:993` / `smtp.office365.com:587` (STARTTLS) | OAuth 2.0 (XOAUTH2) only | Auth: `https://login.microsoftonline.com/common/oauth2/v2.0/authorize`<br>Token: `https://login.microsoftonline.com/common/oauth2/v2.0/token`<br>Scopes: `openid profile email offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send` | Basic auth permanently disabled by Microsoft. Detect M365 IMAP-disabled (`AUTHENTICATE failed` / AADSTS admin consent / protocol disabled) -> surface clear guidance card, never raw error text (`mail/M2-BLOCKED`). |
| **Yahoo Mail** | `imap.mail.yahoo.com:993` / `smtp.mail.yahoo.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.yahoo.com/oauth2/request_auth`<br>Token: `https://api.login.yahoo.com/oauth2/get_token`<br>Scope: `mail-w` | |
| **AOL Mail** | `imap.aol.com:993` / `smtp.aol.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.aol.com/oauth2/request_auth`<br>Token: `https://api.login.aol.com/oauth2/get_token`<br>Scope: `mail-w` | Shares Yahoo developer platform |
| **iCloud Mail** | `imap.mail.me.com:993` / `smtp.mail.me.com:587` (STARTTLS) | App-specific password | — | Apple offers no third-party OAuth; agent navigates `account.apple.com` in kernel browser, person confirms Apple ID 2FA card, generated password stored directly in Vault. |
| **Fastmail** | `imap.fastmail.com:993` / `smtp.fastmail.com:465` (TLS) | App password (OAuth/JMAP later) | — | Fastmail app passwords support scoped IMAP+SMTP; JMAP stays a future option. |
| **GMX / WEB.DE / mail.com** | `imap.gmx.net:993` / `mail.gmx.net:587` (etc. via ISPDB) | Password / App password | — | Agent enables "POP3/IMAP Abruf" in webmail settings when IMAP returns disabled, raising person card only for login/2FA/CAPTCHA. |
| **Zoho Mail** | `imap.zoho.com` (or `.eu`/`.in`) `:993` / `smtp.zoho.com:465` | App password (OAuth later) | — | Region detected from MX/domain. |
| **Generic IMAP/SMTP** | Autoconfig / SRV / Manual | Password / App password | — | Includes self-hosted Dovecot+Postfix drill server. |
| **Proton Mail** | Out of v1 scope | — | — | See §9 "Decisions taken for Miguel". |

**OAuth Redirect URI strategy:**
- Chariox Cloud provides a stateless OAuth redirect landing endpoint `https://app.chariox.com/oauth/mail/callback` (and loopback `http://127.0.0.1:<ephemeral>/oauth/callback` for local/kernel-browser flows).
- In the kernel-browser flow (used by both the Add Account screen and agent-driven setup), the kernel binds a loopback listener on `127.0.0.1` (RFC 8252 native-app loopback redirect, supported by Google, Microsoft, and Yahoo without Cloud ever touching an authorization code!). The authorization code + PKCE verifier stay strictly inside the user's kernel, which exchanges them directly at the provider's token endpoint and writes the refresh token straight into the Vault. Cloud never sees authorization codes or tokens.

## 5. Agent Surface & Signed Declarations (`schemas/ui-actions.json`)

All actions follow `docs/APPS_V2_CONTRACTS.md` §8 and §9:

| Action | Effect | Input summary | Output summary | Transcript / Undo / Gate |
|---|---|---|---|---|
| `mail.accounts` | `read` | `{}` | `{ accounts: [{ id, email, displayName, provider, status, unreadCount, sendPermitted }] }` | No secrets returned |
| `mail.search` | `read` | `{ query?, accountId?, folder?, from?, to?, unreadOnly?, starredOnly?, hasAttachment?, sinceMs?, beforeMs?, includeServer?, limit? }` | `{ messages: [{ id, threadId, accountId, folder, subject, from, dateMs, snippet, unread, starred, labels, hasAttachments }] }` | Scrubbed via `room_secret_observations` |
| `mail.read` | `read` | `{ messageId?, threadId?, includeRawHeaders? }` | `{ threadId, messages: [{ id, subject, from, to, cc, dateMs, textBody, sanitizedHtmlExcerpt, attachments: [{ id, filename, contentType, sizeBytes }] }] }` | Marks read only if `markRead: true` |
| `mail.draft` | `write` | `{ accountId, identityId?, to, cc?, bcc?, subject, textBody?, htmlBody?, replyToMessageId?, replyAll?, attachmentPaths? }` | `{ draftId, accountId, subject }` | Saved to SQLite + IMAP Drafts; Undo deletes draft |
| `mail.send` | `person_confirmed` | `{ draftId? \| (accountId, to, cc?, bcc?, subject, textBody?, htmlBody?, replyToMessageId?, attachmentPaths?) }` | `{ outboxId, sent, queuedOffline, messageId }` | `confirmationView: "mail_send_preview"` (renders To/CC/Subject/Body excerpt/Attachments); `standing: { class: "send_message", account: "accountId" }`. Blocked without card unless owner granted per-account standing send permission (`mail/M5-SEND-PERM`). |
| `mail.move` | `write` | `{ messageIds, targetFolder }` | `{ moved, undoToken }` | Logged in Room transcript; Undo restores prior folder |
| `mail.flag` | `write` | `{ messageIds, seen?, flagged? }` | `{ updated, undoToken }` | Logged in Room transcript; Undo restores prior flags |
| `mail.label` | `write` | `{ messageIds, add?, remove? }` | `{ updated, undoToken }` | Gmail `X-GM-LABELS` or IMAP keywords; Undo reverses |
| `mail.archive` | `write` | `{ messageIds }` | `{ archived, undoToken }` | Moves to Archive folder; Undo restores prior folder |
| `mail.delete` | `write` | `{ messageIds, permanent? }` | `{ deleted, undoToken }` | Moves to Trash by default (`permanent: true` requires `approval` / confirmation); Undo restores from Trash |
| `mail.unsubscribe` | `approval` | `{ messageId }` | `{ method, status }` | Uses RFC 8058 one-click POST or mailto unsubscribe; requires approval card (`approvalReason`) |

**Agent-driven account onboarding:**
When a person says "add my Gmail / iCloud / Fastmail / Outlook":
1. Agent invokes Mail App setup helper (`mail.setup.discover { email }`) to determine provider, IMAP/SMTP settings, and auth method (`oauth2` vs `app_password`).
2. For `oauth2`: kernel starts OAuth PKCE flow in the kernel browser; the login/2FA/consent page projects as the existing Chariox live-page person card (`browser-live-region`). Once the person completes consent, the loopback callback lands in the kernel, exchanges the code, stores the refresh token in Vault, binds the account, and triggers initial sync.
3. For `app_password`: either (a) the agent navigates the provider's security settings in the kernel browser, raising person cards only for sign-in/2FA/CAPTCHA, and captures the generated app password via a kernel-side secret capture / redacted Vault entry, OR (b) asks the person for an existing app password via `chariox.request_credential_secret`. The password is stored directly in Vault and bound to the account; it never enters model context.

## 6. UI Architecture (Desktop, Web & Phone)

- **Host:** One client-rendered App view hosted via `app-view-host` (PR #1907) inside the new Cloud shell (c#923 dock tile with unread badge + c#928 agents panel).
- **Visual language:** Reuses Chariox design tokens (`apps/web/src/styles/tokens/*`: `--page`, `--surface`, `--surface-raised`, `--text`, `--muted`, `--line`, `--space-*`, `--radius-*`, `--text-*`, `--actor-*`, `--color-*`) and follows `apps/web/src/design-system/*` geometry (`--control-height`, `--radius-md`, crisp hairline borders, monochrome foundation with semantic status hues). Light and dark skins both work at DPR 1 and DPR 2.
- **Responsive layout:**
  - **Desktop (`>= 1024px`):** 3-pane layout — Account & Folder rail | Message/Thread list | Reader / Composer pane (plus collapsible Triage / Agent activity drawer in M5).
  - **Medium (`768px–1023px`):** 2-pane layout (collapsible folder drawer + list + reader split or slide-over).
  - **Phone (`< 768px`, M4):** Single-pane navigation stack aligned with the `uimobile` phone plan — Drawer (accounts + folders) -> Thread list (with configurable swipe actions & pull-to-refresh & compose FAB) -> Thread reader -> Full-screen composer. Touch targets `>= 44px`.
- **HTML rendering safety:** Every HTML email renders inside `<iframe sandbox="" referrerpolicy="no-referrer" srcdoc="...">` with strict CSP (`default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:; font-src data:`). External links open via `chariox.host.openLink` with confirmation if deceptive. Remote images are stripped/blocked until the user clicks "Load once" or "Always allow for <sender>".
- **State preservation across App updates:** Composer registers `chariox.view.beforeUpdate` (Apps v2 §8) to flush unsaved draft changes to SQLite/web storage before reload.

## 7. Protocol Change Plan (AGENTS.md Protocol Change Rule)

- **M0 (this PR):** Docs only. Zero protocol changes.
- **M1:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for:
  - `RequiredFeature::TcpTls` and `Capabilities.tcp` in `chariox-app-package`;
  - generalized account credential binding (`GrantAppAccount` supporting TCP/TLS host targets + Vault `app_password` / `oauth2` kinds);
  - built-in App metadata on `AppInstallationSummary` if needed.
- **M2:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) only if OAuth account-auth start/status requests add new `LocalDaemonRequest` variants (prefer reusing existing `StartAppAccountAuth` / `RuntimeInteraction` shapes where possible).
- **M5:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for `StandingClass::SendMessage` and optional `repo` on `GrantAppStandingRequest`.

## 8. Phases & Live Validation Matrix (`mail/*`)

Every code PR runs its phase's cells live on that exact PR head on a rented `boat.dev` machine (kernel built from PR head with `--source-commit` check + Cloud web app dev server + enrolled kernel). Until Miguel's final sitting, provider-independent cells run against a self-hosted Dovecot + Postfix + local autoconfig/SRV stack on the drill boat, and agent cells run with a scripted stand-in agent (`PASS (stand-in)`) exercising the exact `chariox.app_view_*` and `chariox.notification.*` paths.

| Cell | Phase | Pre-sitting live drill target | Sitting live drill target | Pass criteria |
|---|---|---|---|---|
| `mail/M0-DOC` | M0 | Docs review clean (no kernel build) | Miguel reviews M0 in sitting | `docs/MAIL.md`, `docs/MAIL_PARITY.md`, `docs/MAIL_SITTING.md` review-clean |
| `mail/M1-ADD-APPPW` | M1 | Self-hosted IMAP/SMTP + Vault app-password card (`PASS (stand-in)` for local; iCloud/Fastmail `BLOCKED (sitting)`) | iCloud / Fastmail end-to-end with real agent + 2FA card | Account added with no manual server typing; secret only in Vault |
| `mail/M1-AUTOCONFIG` | M1 | 5 real/synthetic providers covering bundled ISPDB (Gmail, Fastmail, GMX), HTTPS autoconfig (local), DNS SRV (local) | Same | All 5 resolve IMAP+SMTP host/port/TLS with zero manual typing |
| `mail/M1-SYNC-PUSH` | M1 | Self-hosted Dovecot + Postfix | Real provider + self-hosted | New mail appears <= 10 s via IDLE; read/star flags sync both ways; kernel restart resumes incrementally (`UIDVALIDITY`/`MODSEQ`) without full resync |
| `mail/M1-SEND` | M1 | Self-hosted Dovecot + Postfix | Real provider | Compose with attachment -> send -> appears in server Sent; reply sets `In-Reply-To`/`References` and threads cleanly |
| `mail/M1-EVENT-AGENT` | M1 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex (`ma.gutierrez`) agent | Incoming mail emits `mail.received`, wakes subscribed agent, agent labels + drafts reply, both visible in Room transcript with Undo |
| `mail/M1-OFFLINE` | M1 | Self-hosted (network paused/dropped) | Same | Compose offline -> persisted in Outbox -> survives kernel restart -> auto-sends on reconnect with zero loss |
| `mail/M1-SECRETS` | M1 | Self-hosted + full kernel home grep | Real provider + OAuth | Recursive grep of kernel home (excluding encrypted `vault.db`), logs, SQLite, transcripts, and agent context finds zero plaintext passwords/tokens |
| `mail/M2-MS-OAUTH` | M2 | `BLOCKED (sitting)` (mock OAuth token-refresh test passes on boat) | Outlook.com + M365 tenant | Agent-driven OAuth with consent card; IMAP/SMTP XOAUTH2 works; refresh token renews access token cleanly |
| `mail/M2-YAHOO-OAUTH` | M2 | `BLOCKED (sitting)` | Yahoo + AOL | Same as Microsoft OAuth |
| `mail/M2-GMAIL-OAUTH` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` via unverified Chariox Google app | Warning screen accepted on card; IMAP/SMTP XOAUTH2 + `X-GM-*` labels work |
| `mail/M2-GMAIL-APPPW` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` | Agent-created app password with 2FA card; password only in Vault |
| `mail/M2-BLOCKED` | M2 | Simulated M365 IMAP-blocked response on boat + `BLOCKED (sitting)` for live M365 tenant | Real M365 tenant with IMAP disabled | Clear actionable person card shown; zero raw IMAP/OAuth error text in UI |
| `mail/M3-PARITY` | M3 | Self-hosted + Playwright visual audit | Same | Every M3 row in `MAIL_PARITY.md` verified on web, Light & Dark, DPR 1 & 2 with screenshots |
| `mail/M3-SEARCH` | M3 | Self-hosted (multi-account) | Same + real accounts | Local FTS5 + IMAP server-side search across multiple accounts with structured filters |
| `mail/M3-REMOTE-IMG` | M3 | Self-hosted + local tracking-pixel HTTP trap | Same | Zero requests hit pixel server by default; "Always allow for sender" loads images for that sender only and persists |
| `mail/M4-PHONE` | M4 | Self-hosted + mobile viewport (`390x844`, `uimobile` plan) | Same + real device/mobile check | Phone flows, swipe actions, notification actions, offline compose/sync verified with screenshots |
| `mail/M5-RULES` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Standing rule ("file receipts" / "draft replies to X") fires on new mail and survives kernel restart |
| `mail/M5-SEND-PERM` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Without permission: `mail.send` blocked on `person_confirmed` card; with owner `GrantAppStanding(send_message, account)`: sends autonomously and logs audit trail |

## 9. Decisions Taken for Miguel

Per `MAIL_PLAN.md` §7 and §8, implementation does not stop for open product decisions. The recommended options below are adopted and recorded here for Miguel to confirm or reverse in the final sitting:

1. **Proton Mail -> Out of v1 scope.**
   - *Rationale:* Proton Mail requires Proton Mail Bridge running locally on the host with its own login/keychain lifecycle; it cannot work on phones or managed kernels without sidecar Bridge management. Users who already run Bridge locally can still add it as a generic IMAP/SMTP account if local loopback is explicitly permitted, but Chariox does not bundle or market Proton Bridge in v1.
   - *Reversibility:* Adding a Bridge preset later requires only an autoconfig profile + explicit localhost allowance.
2. **OpenPGP -> Deferred to post-v1 (after M5).**
   - *Rationale:* Thunderbird for Android delegates OpenPGP to an external Android app (OpenKeychain) over Android IPC, which does not exist on web/desktop/kernel. Building key management, WKD/Autocrypt, and MIME PGP verification cleanly inside Vault + Mail App is a standalone milestone and should not delay core mail + OAuth + phone + agent parity.
   - *Reversibility:* MIME pipeline and message headers preserve `multipart/encrypted` / `multipart/signed` parts cleanly so OpenPGP can plug in later without schema migration.
3. **Local database in Node worker -> Node 24 built-in `node:sqlite` (`DatabaseSync`).**
   - *Rationale:* Runs natively inside the PR #1906 contained Node.js 24 LTS worker with zero native C++ addon builds, full FTS5 support, and identical behavior on Linux and macOS.
4. **Secret handling for IMAP/SMTP -> Kernel-side `tcp.write_secret` injection.**
   - *Rationale:* Stronger than handing plaintext passwords or tokens into the Node worker: neither app passwords nor OAuth refresh/access tokens ever enter the worker's JS heap, SQLite, or logs, making `mail/M1-SECRETS` structurally enforced by the kernel boundary.
5. **Pre-sitting drill mail server -> Dovecot + Postfix + local DNS/autoconfig on each boat.dev drill sandbox.**
   - *Rationale:* Exercises real IMAP4rev1 IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, MIME attachments, SMTP submission with STARTTLS/TLS, and RFC 6186 SRV + HTTP autoconfig without depending on external providers or Miguel's sitting.

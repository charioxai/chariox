# Chariox Mail — Technical Design Note (M0)

Status: M0 design specification (area M, queue rows 856–859).
Companion documents:
- [MAIL_PARITY.md](MAIL_PARITY.md) — feature-by-feature parity inventory derived from `thunderbird/thunderbird-android` (`a58f69a1`).
- [MAIL_SITTING.md](MAIL_SITTING.md) — single-sitting checklist for Miguel's manual steps (OAuth registrations, test accounts, sign-in/2FA cards, open decisions).

## 1. Trust Model & Architectural Principles

**Trust model (binding, per owner's Chariox Mail plan §3, area M rows 856–859):**
Chariox Mail (`com.chariox.mail`) is Chariox's own signed, preinstalled built-in App, and it is **trusted**. We never design against a hostile Mail App.
- The Mail App speaks IMAP/SMTP, parses and builds MIME, and owns its send state, outbox, and crash recovery in its own SQLite database using unmodified Node.js libraries (`imapflow`, `nodemailer`, `mailparser`).
- The kernel never parses MIME and never speaks IMAP or SMTP. It contains **zero mail-specific code**: no SMTP submission, MIME serialization, send tickets, attachment staging, or SMTP fencing in Rust.
- Security boundaries protect what reaches the **model** (passwords, app passwords, and OAuth tokens never enter an agent's context, Room transcripts, App SQLite, or logs) and gate **agent-initiated actions** (an agent cannot send mail without the owner's approval card or per-account standing permission).

**Architectural principles:**
1. **Built-in Chariox App, not kernel mail code.** Every kernel ships the signed `com.chariox.mail` v2 package preinstalled and activated through the standard Apps v2 lifecycle.
2. **General kernel services only ("App network access").** Anything the Mail App needs from the kernel is built once as a generic Apps v2 capability reusable by any App:
   - permissioned outbound TCP/TLS exposed to the Node worker as a `node:net`/`node:tls`-compatible socket;
   - DNS lookups (`MX`, `SRV`, `TXT`);
   - Vault-backed App accounts with kernel-side secret injection on TLS connections and OAuth token refresh;
   - approval / confirmation cards (`app_view_confirmation` + `InspectAppConfirmationInput`) and account-scoped standing permissions (`StandingClass::SendMessage`);
   - typed App outgoing events flowing through the existing Notification Center and agent-trigger path.
3. **One engine, shared mailboxes.** The person's UI view and subscribed Room agents read and act on the same local SQLite store inside the Mail App installation. Cloud never proxies or stores mail content, OAuth authorization codes, or mail credentials.
4. **Strict secret isolation.** OAuth refresh tokens, OAuth client secrets, and app passwords live exclusively in the Chariox Encrypted Vault (`CharioxEncryptedCredentialVaultStore`). Zero secret material is ever written to logs, App SQLite data, Room transcripts, or model context.
5. **Human gate on outbound mail.** By default an agent drafts and the person sends (`person_confirmed` action via `app_view_confirmation` with full envelope + body review). An agent can send without a new confirmation card only when (a) the owner has granted an active per-account standing send permission (`GrantAppStanding`, `StandingClass::SendMessage`), or (b) the calling agent is executing inside a live owner-approved `/sudo` task, preserving `APP-CONFIRM-01` (`docs/APPS_V2_CONTRACTS.md` §9).

## 2. System Topology

```
┌─────────────────────────────────────────────────────────────────────────┐
│ Web / Desktop / Phone Client (Cloud new shell c#923 + c#928)            │
│  ┌──────────────────────────────┐   ┌────────────────────────────────┐  │
│  │ Mail App View (iframe)       │   │ Room / Agents Panel / Inbox    │  │
│  │ via app-view-host (#1907)    │   │ Registered cards & transcripts │  │
│  └──────────────┬───────────────┘   └───────────────┬────────────────┘  │
└─────────────────┼───────────────────────────────────┼───────────────────┘
                  │ E2EE relay / local WS (existing kernel protocol)
┌─────────────────▼───────────────────────────────────▼───────────────────┐
│ Chariox Kernel (runtime authority — generic App capabilities only)      │
│  ├─ Built-in App Loader (activates signed com.chariox.mail v2 package)  │
│  ├─ App Backend Broker (App network access, brokerContract 1.2.0)       │
│  │   ├─ Outbound TCP/TLS socket + DNS (MX/SRV/TXT)                      │
│  │   ├─ Vault-backed App accounts (secret injection + OAuth refresh)    │
│  │   ├─ Standing Permission & Confirmation Gate (APP-CONFIRM-01)        │
│  │   └─ App Event Pump -> Notification Center & Agent Triggers          │
│  ├─ Kernel Browser (OAuth consent / app-password setup + live cards)    │
│  └─ Contained Node.js LTS Worker (PR #1906, seccomp/Landlock/Seatbelt)  │
│      └─ com.chariox.mail backend (trusted built-in App)                 │
│          ├─ Autoconfig (ISPDB + HTTPS + MX + Autodiscover + SRV)        │
│          ├─ IMAP Sync & IDLE (imapflow over node:net/tls BrokerSocket)  │
│          ├─ SMTP Outbox & Send (nodemailer over BrokerSocket + SQLite)  │
│          ├─ MIME Parser (mailparser) & JWZ Threading                    │
│          └─ Per-account SQLite + FTS5 (node:sqlite in installation data)│
└─────────────────────────────────────────────────────────────────────────┘
```

## 3. General Kernel Services (Reusable Across Apps)

### 3.1 App Network Access: Outbound TCP/TLS Socket & DNS (`capabilities.tcp`)

PR #1906 (`packages/app-node-worker`) enforces default-deny OS containment (seccomp + Landlock on Linux, Seatbelt on macOS): direct `socket`/`connect` syscalls are blocked inside the worker. Rather than weakening containment, the kernel broker exposes a generic outbound TCP/TLS and DNS capability for any v2 App declaring `capabilities.tcp` (`RequiredFeature::TcpTls`, broker contract `1.2.0`):

- **Manifest declaration (`capabilities.tcp`):**
  ```json
  {
    "tcp": {
      "allowedPorts": [143, 443, 465, 587, 993, 2525],
      "allowDynamicHosts": true,
      "dnsSrvPrefixes": ["_imaps._tcp", "_imap._tcp", "_submissions._tcp", "_submission._tcp"],
      "requireTls": true,
      "allowStartTls": true
    }
  }
  ```
  `AuthoritySet` includes these atoms so installation/updates surface them cleanly and require re-approval if expanded.
- **Security policy enforced in the kernel:**
  - Blocks loopback (`127.0.0.0/8`, `::1`), link-local (`169.254.0.0/16`, `fe80::/10`), RFC 1918 private ranges, and cloud metadata IPs after DNS resolution (DNS-rebinding safe). An explicit drill/dev override (`CHARIOX_APP_TCP_ALLOW_LOOPBACK=1` + optional `CHARIOX_APP_TCP_EXTRA_CA_PEM`) permits local self-hosted test servers during automated drills without changing production defaults.
  - Enforces TLS 1.2+ with system root CAs (`rustls` + `webpki-roots`). Direct TLS connects immediately with TLS; STARTTLS upgrades the same kernel socket in place via `tcp.upgrade_tls`. Vault secret binding (`tcp.bind_account`) is refused until TLS is active.
  - Bounds concurrent open streams per worker (default 32) and FD3 wire frame sizes (1 MiB).
- **Generic FD3 broker RPCs:**
  - `tcp.connect { host, port, tls, sni?, timeoutMs? } -> { streamId, tls, remoteAddress, remotePort, servername }`
  - `tcp.upgrade_tls { streamId, serverName? } -> { tls, servername }`
  - `tcp.bind_account { streamId, accountLabel, expectedBindingId?, username? } -> { placeholder, username, bindingId }` — verifies active TLS, exact `(peer_host, peer_port)` match against the owner's `GrantAppAccount` endpoints, and when `expectedBindingId` is supplied, atomically verifies that the resolved active binding's `vault_binding_id` equals `expectedBindingId` (`BINDING_MISMATCH` if rebound, closing any same-host/same-port race between an App's pre-check and socket authentication). Returns an ephemeral per-stream opaque placeholder. Subsequent `tcp.write` calls transparently substitute the Vault secret (raw, base64, SASL `PLAIN`, `XOAUTH2`, `OAUTHBEARER`) immediately before TLS encryption, and `tcp.read` scrubs the secret via `HttpSecretBoundary`.
  - `tcp.write { streamId, dataBase64 } -> { written }`
  - `tcp.read { streamId, maxBytes?, timeoutMs? } -> { dataBase64, eof, timedOut? }`
  - `tcp.close { streamId } -> { closed }`
  - `dns.resolve_mx { domain } -> { records: [{ priority, host }] }`
  - `dns.resolve_srv { name } -> { records: [{ priority, weight, port, host }] }`
  - `dns.resolve_txt { name } -> { records: [string] }`
- **`node:net`/`node:tls`-compatible Node worker socket (`chariox:app/tcp@1.2.0`):**
  - `worker-host.mjs` exposes `BrokerSocket` (extending `stream.Duplex`) via `tcp.createConnection(options, cb)` and `tcp.connectTls(options, cb)`, with an `onTlsEstablished(sock)` async hook that runs after TLS handshake (both direct TLS and STARTTLS) and before emitting `'secureConnect'`.
  - When `brokerContract === "1.2.0"`, `worker-host.mjs` intercepts `node:tls.connect({ socket, ... })` whenever `socket` is a `BrokerSocket` and routes it through kernel `tcp.upgrade_tls` + `onTlsEstablished` rather than running TLS inside Node.
  - Full-duplex kernel stream I/O lets `imapflow` (via `options.transport.connect` and `options.transport.upgrade`, including `IDLE` and `STARTTLS`) and `nodemailer` (via `getSocket` for both direct TLS on 465 and `STARTTLS` on 587) run unchanged inside the sandboxed Node worker while TLS termination and Vault secret binding (`tcp.bind_account`) remain strictly inside the kernel.

### 3.2 Vault-Backed App Accounts & Secret Injection

Building on `CharioxEncryptedCredentialVaultStore` (M26), `GrantAppAccount` (`docs/APPS_V2_CONTRACTS.md` §10), and `room_secret_observations.scrub`:

- **Credential kinds stored in Vault** (never in App SQLite or config):
  1. `secret` / app password — username + secret bound to an App installation account label and allowed TCP endpoints (`[(host, port, starttls)]`).
  2. `oauth2` — provider id, client id, token endpoint, scopes, refresh token, and cached short-lived access token + expiry.
- **Owner authority for account binding (`GrantAppAccount`):**
  - Preserves Apps v2 §10: **only the owner may bind an account to an App installation (`GrantAppAccount`); there is no agent tool that binds silently.**
  - Each binding records `auth_kind`, `tcp_endpoints: [{ host, port, starttls }]`, and `vault_binding_id`.
  - **Direct UI setup (human actor):** When the owner completes Add Account inside the Mail App view, the owner's client invokes `GrantAppAccount` directly after Vault storage / OAuth capture.
  - **Agent-driven setup:** An agent may run autoconfig discovery and drive the kernel browser up to sign-in/2FA/consent (`popup_browser_region` / `owner_handoff_click` / `owner_handoff_input`) or request an app password (`vault_secret_request` / `credential_secret_capture`). Binding the resulting Vault entry to `com.chariox.mail` ALWAYS requires an explicit owner decision through the existing registered `app_binding_permission` card; only the owner's approval executes `GrantAppAccount`.
- **Zero-secret worker authentication (`tcp.bind_account`):**
  - Requires an active TLS stream, verifies that `(peer_host, peer_port)` matches an endpoint in the active `GrantAppAccount` binding, and when `expectedBindingId` is provided, atomically verifies that the active `vault_binding_id` matches `expectedBindingId` **before reading Vault** (`ENDPOINT_NOT_BOUND` or `BINDING_MISMATCH` if mismatched).
  - Returns an ephemeral opaque placeholder that unmodified libraries (`imapflow`, `nodemailer`) pass as `auth.pass` or `auth.accessToken`; the kernel substitutes the real secret (or refreshed OAuth access token) right before TLS write and scrubs any echoed secret on read.
  - Refresh tokens never leave the kernel process; passwords and access tokens never enter Node memory, App SQLite, logs, transcripts, or model context.
  - If the Vault is locked when a sync/send runs, the kernel raises the existing registered `vault_unlock` card and resumes once unlocked.
  - If an OAuth refresh returns `invalid_grant` or an M365 tenant blocks IMAP, the kernel returns a typed error code (`reauth_required`, `imap_disabled_by_tenant`, `cert_untrusted`) to the Mail App without raising an unregistered runtime card type (section 3.6).

### 3.3 Account-Scoped Standing Permissions (`StandingClass::SendMessage`)

`docs/APPS_V2_CONTRACTS.md` §1 and §9 implement owner-only standing permissions (`GrantAppStanding`, `RevokeAppStanding`, `ListAppStanding`, `/app standing grant|list|revoke`) with expiry and usage counting, currently scoped to GitHub repositories (`repo: owner/name`, `StandingClass::{Merge, Close, DeleteBranch, Review}`).

We generalize this for account-scoped Apps:
- Add `StandingClass::SendMessage` (`"send_message"`).
- Allow `standing.repo` in `UiActionDeclaration` and `GrantAppStandingRequest.repo` to be optional when `standing.account` is present; an account-scoped standing permission covers `(owner, installation_id, account, vault_binding_id, class)`.
- Existing repo-scoped classes (`merge`, `close`, `delete_branch`, `review`) continue to require `repo`.
- Revoking or rebinding the account's Vault entry (`vault_binding_id` change) automatically invalidates its standing send permission (matching §9's invariant).

### 3.4 Preinstalled Built-in App Lifecycle

Every kernel ships `com.chariox.mail` preinstalled:
- The signed v2 `.chariox-app` bundle (built from `apps/mail/` in this repo) is packaged alongside the kernel binary (installed in `CHARIOX_BUILTIN_APPS_DIR` / `<exe_dir>/builtin-apps/` and verified against the pinned Chariox first-party publisher key).
- On kernel boot (and on new owner profile initialization), `BuiltInAppBootstrapper` checks if `com.chariox.mail` is already installed for the owner:
  - If absent, activates it through the normal v2 release-store + installation path with pre-approved first-party built-in capabilities (no install wizard needed on first run).
  - If an older built-in version is installed on the `release` channel, runs forward migrations and activates the newer built-in release without losing local SQLite data or Vault bindings.
  - A `dev` channel push in a Room still overrides it in that Room for development, per `docs/APPS_V2_CONTRACTS.md` §3.

### 3.5 Incoming Mail Events -> Notification Center & Agent Triggers

Mail uses the single existing notification path (`docs/NOTIFICATION_CENTER_PLAN.md` §2, §6.1a, §6.2; `docs/EVENT_TRIGGER_PROTOCOL.md`):
- `com.chariox.mail` declares outgoing event `mail_received` (version 1) in `schemas/events.json`, with 4 source-declared options (`x-chariox-options`, matching §6.2's maximum of 4):
  1. `account` (`text`) — account email/id
  2. `folder` (`text`) — canonical folder role or path (e.g. `INBOX`)
  3. `from_domain` (`text`) — normalized sender domain
  4. `is_important` (`boolean`) — server importance/VIP flag
- **Unambiguous occurrence identity & retrievable message reference (aligned with `app_event.rs`):**
  - Because IMAP `UID` and `UIDVALIDITY` are mailbox-scoped (two folders in one account can share both), the worker computes `occurrenceId = sha256(accountId + "\0" + folderId + "\0" + folderUidValidity + "\0" + uid)`, where `folderId` is the folder's stable canonical identifier. Two folders with identical `UIDVALIDITY` and `UID` always produce distinct occurrence IDs and never suppress each other.
  - Because the existing kernel App-event adapter (`apps/kernel/src/durable_state/workflow_notifications/app_event.rs`) delivers the occurrence envelope (`occurrence_id`), `WorkflowOutputPayload.data` (the 4 declared `x-chariox-options`), and `output.message` (`text`, up to 32 KiB):
    1. `messages` in Mail SQLite stores a unique index on `occurrence_id`, and `mail_read` accepts `{ occurrenceId }` (as well as `{ messageId }` or `{ threadId }`), so any woken agent can open the exact triggering message directly from `occurrence_id`.
    2. In addition, `text` carries `"<Sender>: <Subject>"` followed by `message_id=<id> account=<account> folder=<folder>`, so both `mail_read { occurrenceId }` and `mail_read { messageId }` resolve unambiguously to the exact message.
  - Full message bodies stay in Mail SQLite and are fetched on demand via `mail_read`.
- When IDLE or polling detects a newly synced message (suppressed during initial historical backfill), the worker emits `events.emit`. Agents subscribe via `chariox.notification.subscribe`; people subscribe via Notification Center (`SubscribePerson`). Both survive kernel restarts.

### 3.6 Registered Runtime Cards & Non-Card Surfaces (`docs/RUNTIME_CARD_RULES.md`)

Per `docs/RUNTIME_CARD_RULES.md`, only individually registered types in `docs/runtime-card-types.json` (with matching approval in `docs/card-decisions.json`) may be raised as kernel runtime cards. Chariox Mail introduces **zero unregistered card types** for M1–M5 and maps every flow strictly onto existing registered types or in-app UI surfaces:

| Mail flow | Surface | Registered card type (from `docs/runtime-card-types.json`) or non-card surface |
|---|---|---|
| OAuth login, 2FA, passkey, CAPTCHA, consent, or app-password web page in kernel browser | Live browser card | `popup_browser_region`, `owner_handoff_click`, `owner_handoff_input` |
| Vault locked during sync / send / setup | Vault card | `vault_unlock` |
| Redacted app-password entry / browser secret capture | Vault card | `vault_secret_request`, `credential_secret_capture`, `credential_enrollment` |
| Owner approval to bind a newly authenticated mail account to `com.chariox.mail` during agent setup | App binding card | `app_binding_permission` |
| Agent invoking `mail_send` (when no standing grant or `/sudo`) or `mail_delete_permanent` | Confirmation card (`APP-CONFIRM-01`) | `app_view_confirmation` (M1 registers static action copy `copy.inspect_full_input = "Inspect full input"` on `app_view_confirmation` in `docs/runtime-card-types.json` and regenerates `packages/kernel-client/src/runtime-card-types.ts`; clients consume `runtimeCardCopy.app_view_confirmation.inspect_full_input` directly) |
| Agent invoking `mail_unsubscribe` | Action approval card | `app_view_action` |
| Agent asking owner to decide next step during setup (e.g. M365 tenant blocks IMAP -> ask admin vs switch account; untrusted server certificate) | Agent question card | `Question` |
| Agent notifying owner of mail triage result when asked | Notice | `notify_person_notice_origin_agent` |
| Account re-sign-in needed, M365 IMAP disabled, missing Sent folder, sync error | **In-app Mail status banner / dialog** (non-card) | Rendered inside the Mail App view with clear human guidance and a one-click Reconnect / Fix action; zero raw IMAP/OAuth error text. No unregistered runtime card is emitted. |
| Mail notification actions on phone (Archive, Delete, Mark Read, Reply) | Mail App notification surface / OS notification action | Invokes Mail App view/backend actions directly; does not create an unregistered runtime card type. |

If Miguel later chooses to add dedicated Mail card types to `docs/runtime-card-types.json`, that approval is tracked separately in `docs/MAIL_SITTING.md` and is not a prerequisite for M1–M5.

## 4. Mail Engine Design (`apps/mail/`)

### 4.1 Runtime & Libraries

- **Runtime:** `runtime.engine: "node"`, Node.js 24 LTS contained worker (PR #1906).
- **Dependencies (per Chariox Mail plan §3, permissive OSS licenses):**
  - `imapflow` (MIT) — IMAP4rev1/rev2 client supporting IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, `X-GM-EXT-1`, running unchanged over `BrokerSocket` via `options.transport` (`connect` and `upgrade`).
  - `nodemailer` (MIT-0) — SMTP client and RFC 5322/MIME serializer (`createTransport` with `getSocket` returning `BrokerSocket`), handling direct TLS (465), STARTTLS (587, upgraded via brokered `tls.connect` interception -> `tcp.upgrade_tls` + `onTlsEstablished` -> `tcp.bind_account` before `AUTH`), attachments, inline `cid:` parts, and privacy headers (`hideUserAgent`, `hideTimezone`).
  - `mailparser` (MIT) — streaming RFC 5322 / MIME parser (`simpleParser`) with HTML/text/attachment/CID extraction.
  - `node:sqlite` (`DatabaseSync`, built into Node 24 LTS) — zero native addons; stores per-account cache and outbox under the installation's writable `data/` directory.

### 4.2 Local SQLite Schema (`data/mail.db`)

WAL mode, single SQLite database per installation with strict `account_id` partitioning and schema migrations (`PRAGMA user_version`):
- `accounts` — `id`, `email`, `display_name`, `color`, `avatar_json`, `imap_config_json`, `smtp_config_json`, `auth_kind` (`app_password` | `oauth2`), `vault_account_label`, `vault_binding_id`, `provider_id`, `sync_settings_json`, `delete_policy_json`, `status`, `last_error_code`, `created_at_ms`. (Zero secrets stored here.)
- `identities` — `id`, `account_id`, `name`, `email`, `reply_to`, `signature_text`, `signature_html`, `signature_position`, `is_default`.
- `folders` — `id`, `account_id`, `path`, `delimiter`, `special_use` (`inbox|archive|drafts|sent|spam|trash|all`), `uid_validity`, `uid_next`, `highest_modseq`, `sync_enabled`, `push_enabled`, `notify_enabled`, `in_top_group`, `visible`, `unread_count`, `total_count`.
- `messages` — `id` (stable unique primary key), `occurrence_id` (unique indexed `sha256(accountId\0folderId\0uidValidity\0uid)`), `account_id`, `folder_id`, `uid`, `modseq`, `message_id` (RFC 5322), `in_reply_to`, `references_json`, `thread_id`, `gm_msgid`, `gm_thrid`, `subject`, `from_json`, `to_json`, `cc_json`, `bcc_json`, `date_ms`, `arrival_ms`, `snippet`, `flags_json` (`\Seen`, `\Flagged`, `\Answered`, `\Draft`, `\Deleted`), `labels_json`, `has_attachments`, `size_bytes`, `body_fetched`, `list_unsubscribe_json`.
- `message_bodies` — `message_id`, `text_body`, `html_body`, `raw_headers`, `fetched_at_ms` (populated on demand; evicted LRU if cache exceeds configured cap).
- `attachments` — `id`, `message_id`, `part_id`, `filename`, `content_type`, `size_bytes`, `sha256`, `content_id`, `is_inline`, `local_blob_path` (downloaded on open into `data/blobs/`).
- `drafts` — `id`, `account_id`, `identity_id`, `version` (monotonically incremented on every edit), `remote_draft_binding_id`, `remote_mailbox`, `remote_uid`, `remote_uid_validity` (all four persisted atomically together from the successful IMAP `APPEND` of that exact draft version; cleared if not yet appended or if any component is unavailable), `envelope_json` (`from`, `reply_to`, `to`, `cc`, `bcc`, `subject`, `in_reply_to`, `references`, `disposition_notification_to`), `hide_user_agent`, `hide_timezone`, `text_body`, `html_body`, `parts_json` (`[{ id, filename, content_type, disposition, content_id, size_bytes, sha256 }]`), `message_digest`, `updated_at_ms`.
- `messages_fts` — SQLite FTS5 virtual table indexing `subject`, `from_text`, `to_text`, `snippet`, `text_body`, `attachment_names`, synchronized atomically whenever messages are inserted, updated, or purged.
- `outbox` — `id`, `account_id`, `identity_id`, `vault_binding_id`, `draft_id`, `draft_version`, `remote_draft_binding_id`, `remote_draft_mailbox`, `remote_draft_uid`, `remote_draft_uid_validity`, `snapshot_json` (immutable confirmed envelope + body + attachment refs), `message_digest`, `rfc822_message_id`, `recipient_outcomes_json` (`{ [addr]: { status: "pending"|"accepted"|"rejected_retryable"|"rejected_permanent", smtpCode?, error? } }`), `send_after_ms`, `status` (`queued|sending|sent|partial_failure|paused_rebind|uncertain|failed`), `attempts`, `last_error_code`, `created_at_ms`.
- `pending_ops` — offline mutation journal (`mark_read`, `flag`, `move`, `copy`, `delete`, `label`, `expunge`) recording `(source_binding_id, source_folder, source_uid_validity, uids)` at enqueue time so reconnect replay verifies `source_binding_id === account.vault_binding_id`, authenticates with `expectedBindingId: op.sourceBindingId` on `tcp.bind_account`, and holds `getMailboxLock(source_folder)` continuously from the `mailbox.uidValidity === source_uid_validity` check through the UID operation (marking stale ops `stale_binding` or `stale_uid_validity` and surfacing an explicit notice rather than mutating an unrelated message on a rebound server or rebuilt mailbox); also stores inverse metadata for Undo.
- `remote_image_allowlist` — `(account_id, sender_address, allowed_at_ms)` for per-sender remote image approval.
- `preferences` — general display/interaction/notification/privacy settings JSON.

### 4.3 Sync, IDLE, Offline Expunge Reconciliation & Reconnect Semantics

1. **Initial sync per folder:** `SELECT` folder -> record `uidValidity`, `uidNext`, `highestModseq` -> fetch last `local_folder_size` (default 250) headers + bodies via `imapflow` and parse with `mailparser`. Initial backfill suppresses `mail_received` notifications.
2. **Incremental sync, offline expunge reconciliation & restart recovery:**
   - **UIDVALIDITY changed:** invalidate that folder's cached rows (including `message_bodies` and `messages_fts` entries) and resync cleanly.
   - **QRESYNC (RFC 7162) active on the selected mailbox:** used only when BOTH server capabilities advertise `QRESYNC` AND the `SELECT` / `ImapFlow` mailbox result confirms `mailbox.qresync === true` (not `NOMODSEQ` / `qresync: false`). Apply `VANISHED (EARLIER)` responses to purge expunged UIDs, apply flag deltas, and fetch new UIDs `uidNext:*`.
   - **Fallback whenever `mailbox.qresync !== true` (CONDSTORE-only, `NOMODSEQ`, or plain IMAP4rev1):**
     1. Fetch new messages `UID uidNext:*`.
     2. Fetch flag deltas (`changedSince: highestModseq` when `CONDSTORE` is supported and the mailbox has a valid `MODSEQ`, else `UID FETCH` over cached UIDs).
     3. **Expunge reconciliation (strict UID matching):** run `UID SEARCH UID <minCachedUid>:<maxCachedUid>` via `imapflow` (`search({ uid: `${min}:${max}` }, { uid: true })`); compute `expunged = localCachedUids \ serverUids` and delete all `expunged` rows from `messages`, `message_bodies`, `attachments`, and `messages_fts`.
   - A kernel restart reopens SQLite, reads saved `uidValidity`/`uidNext`/`highestModseq`, reconnects IDLE, and reconciles only deltas and expunges — never a full resync (`mail/M1-SYNC-PUSH`).
3. **Real-time push:** Maintain `imapflow` IDLE on up to `max_push_folders` (default 5: INBOX first, then user-enabled push folders). Re-issue IDLE every 24 minutes (before RFC 2177's 29-minute timeout). Handle live `exists`, `expunge`, and `flags` events immediately. Exponential backoff (2s -> 5s -> 15s -> 60s) on transient disconnects.
4. **Polling fallback:** Register kernel `schedule.set` wakes for folders configured with polling or servers lacking IDLE.
5. **Two-way flag & folder sync:** Local actions update SQLite optimistically, append to `pending_ops` with `(source_binding_id, source_folder, source_uid_validity, uids)`, push to IMAP immediately when online, and reconcile server-side changes via IDLE/reconnect. Before replaying any queued UID mutation (`flag`, `move`, `delete_permanent`), `flushPendingOps` checks `op.sourceBindingId === account.vaultBindingId` (if missing or mismatched, marks the op `stale_binding` without connecting), opens a dedicated `ImapFlow` connection passing `expectedBindingId: op.sourceBindingId` to `tcp.bind_account` (so even a same-endpoint rebind during TLS handshake fails cleanly with `BINDING_MISMATCH`), and holds `getMailboxLock(op.sourceFolder)` continuously from `mailbox.uidValidity === op.sourceUidValidity` through the UID mutation. If `UIDVALIDITY` changed or the binding changed while offline, the stale op is NOT replayed (preventing mutating an unrelated message on a rebuilt folder or rebound server), is marked `stale_uid_validity` or `stale_binding`, and surfaces a non-blocking banner in the Mail UI telling the user the offline action was skipped.

### 4.4 Outbox, SMTP Send, Partial Delivery & Crash Recovery (App-Owned SQLite + `nodemailer`)

Because the Mail App is trusted (section 1), outbound send state, partial-recipient tracking, and crash recovery live cleanly in the App's own SQLite `outbox` table, and MIME composition + SMTP transmission run directly in `nodemailer` over `BrokerSocket`:

1. **Draft, Complete Serialized Frame Budget, Staged Attachments & Outbox:**
   - Because worker IPC frames are capped at 1 MiB (`packages/app-runtime/src/worker_peer/README.md`), the complete JSON-serialized request frame is bounded before dispatch and before saving:
     - **Attachments always staged:** `mail_draft` never accepts inline base64 attachment bytes (`parts[]` references only `{ stagedPartId }` uploaded via bounded `<= 256 KiB` chunks through `mail_attachment_stage`, or imported via `files.import` from the UI file picker, into `data/blobs/<partId>.bin`). Any single or multi-attachment set stays strictly within bounded frames.
     - **Serialized JSON budget (`<= 192 KiB`):** `mail_draft` checks `Buffer.byteLength(JSON.stringify(draftResponse), "utf8") <= 192 * 1024` BEFORE saving (accounting for JSON escaping such as backslashes/quotes plus all envelope metadata, `draftId`, `draftVersion`, and part digests, leaving `>= 64 KiB` headroom below the 256 KiB App view bridge result limit in `browser-app-view-actions.mjs` and well below the 1 MiB worker peer frame limit). Callers also check encoded size before dispatch; any body whose serialized draft response exceeds `192 KiB` is rejected with `SNAPSHOT_TOO_LARGE` before saving (zero orphan draft created; callers attach oversized content as a staged file part via `mail_attachment_stage`).
   - `mail_draft` persists the draft in SQLite (with local attachment blobs in `data/blobs/` and resolved `hideUserAgent`/`hideTimezone` flags), clears any prior version's remote draft tuple on edit, and when synced to IMAP `Drafts`, atomically persists that exact version's complete 4-tuple `(remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity)` from the successful `APPEND` (leaving all four null if any component is unavailable so a reopened draft never guesses which binding wrote the UID). It returns `{ draftId, draftVersion, sendSnapshot }` with deterministic RFC 8785 `messageDigest`.
   - `mail_send` requires the complete message snapshot including `vaultBindingId` (pinned from `mail_draft` / confirmation input, never silently substituted at enqueue time) so the confirmation card (`app_view_confirmation` + `InspectAppConfirmationInput`) displays the exact account binding, recipients, subject, attachments, and body before the owner confirms (or bypasses the card only under an active owner `GrantAppStanding(send_message, account)` bound to the same `vaultBindingId` or live `/sudo` task).
   - Once `mail_send` is invoked, the Mail App validates `messageDigest` (and optional `draftVersion`), loads the complete `(remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity)` 4-tuple directly from that exact persisted `drafts` row (omitting all four if any component is unavailable, never reconstructing the binding from current account state), assigns a deterministic `Message-ID`, initializes `recipient_outcomes_json` with every `to`/`cc`/`bcc` address in `pending`, and persists an immutable row in SQLite `outbox` carrying the **approved `vaultBindingId`** from the confirmed input plus `draft_id`, `draft_version`, and that version's loaded remote draft 4-tuple.
2. **Pre-Dispatch & Socket-Auth Binding Guard + SMTP Submission (`nodemailer` over `BrokerSocket` — Direct TLS & STARTTLS):**
   - **Pre-dispatch + atomic socket-auth rebind check (every attempt, including initial enqueue, reconnect retries, and partial-delivery subset retries):** Before opening any SMTP connection, `MailOutboxService` compares the row's approved `vault_binding_id` against the account's current `vault_binding_id`, AND passes the approved `vault_binding_id` as `expectedBindingId` to `tcp.bind_account` inside the kernel when authenticating the TLS socket. If they differ before connect — OR if a same-host/same-port rebind occurs during the TLS handshake before `tcp.bind_account`, causing the kernel to reject authentication with `BINDING_MISMATCH` without reading Vault — `MailOutboxService` immediately persists `status = 'paused_rebind'` (`last_error_code = 'ACCOUNT_REBOUND'`) with **zero** authenticated SMTP delivery; `paused_rebind` survives restarts until the owner explicitly confirms **Send with new account** (updating `vault_binding_id` for SMTP dispatch while keeping `remote_draft_binding_id` unchanged) or **Discard** (`failed`, zero delivery).
   - Otherwise, `MailOutboxService` marks the row `sending`, increments `attempts`, and creates a `nodemailer` transport with `getSocket` returning a `BrokerSocket` to the configured `account.smtp.host` and `account.smtp.port` (honoring whatever owner-approved port and TLS mode were chosen during setup — e.g. `465`, `587`, or `2525`):
     - **Direct TLS (`account.smtp.tls === true && !account.smtp.starttls`, e.g. port 465):** opens `tcp.createConnection({ host: account.smtp.host, port: account.smtp.port, tls: true, onTlsEstablished })`, runs `tcp.bind_account { ..., expectedBindingId: row.vaultBindingId }` once TLS is established, and invokes `getSocket`'s callback with **`{ connection: sock, secured: true }`** so `nodemailer` sets `alreadySecured = true` and performs **zero** second TLS handshake (one TLS handshake, one binding-pinned `tcp.bind_account`).
     - **STARTTLS (`account.smtp.starttls === true`, e.g. port 587 or 2525):** opens a plaintext `tcp.createConnection({ host: account.smtp.host, port: account.smtp.port, tls: false, onTlsEstablished })` and invokes `getSocket`'s callback with **`{ connection: sock, secured: false }`**. `nodemailer` sends `EHLO` + `STARTTLS` and calls `node:tls.connect({ socket: sock, ... })`, which `worker-host.mjs` intercepts and routes to kernel `tcp.upgrade_tls` followed by `onTlsEstablished` -> `tcp.bind_account { ..., expectedBindingId: row.vaultBindingId }` BEFORE `nodemailer` runs `AUTH` (one STARTTLS upgrade, one binding-pinned `tcp.bind_account`).
   - Privacy headers follow the snapshot flags: `hideUserAgent` omits `User-Agent`/`X-Mailer`; `hideTimezone` formats `Date` in UTC `+0000`.
3. **Phase & Per-RCPT Tracked Delivery Outcomes + Scoped Local & Remote Draft Cleanup:**
   - Each attempt records its exact target recipient subset (`attemptRecipients`) and observes SMTP `MAIL FROM` and `RCPT TO` commands/replies and the exact end-of-`DATA` terminator transition directly on the `BrokerSocket` stream:
     - Tracks `mailFromResult: { code, message } | null` and `rcptResults: Map<addr, { code, status: "passed" | "rejected_retryable" | "rejected_permanent" }>` as replies arrive BEFORE `DATA`. Because RFC 2920 `PIPELINING` lets `nodemailer` send `MAIL FROM`, `RCPT TO`, and `DATA` in one flight, a failed `MAIL FROM` (e.g. `452`) can be followed by pipelined `RCPT` `503` replies ("need MAIL command"): **`MAIL FROM` rejection ALWAYS takes precedence over pipelined `RCPT` replies from the same attempt.** Per-recipient `rcptResults` are used ONLY when `MAIL FROM` succeeded (`2xx`).
     - Tracks three wire phases: `pre_data` -> `in_data_body` (when `DATA\r\n` is written) -> **`terminator_sent`** (only when the end-of-data `\r\n.\r\n` terminator — or final `BDAT ... LAST` chunk — is handed to `BrokerSocket`, sliding a small tail buffer across write chunks).
     - Because `nodemailer` throws a final `DATA` error before exposing per-recipient `RCPT` rejections (and reports mid-`DATA` socket close/timeout with `command: "CONN"`), `rcptResults` and the 3-stage phase tracker preserve exact per-recipient and delivery truth in every error path.
   - Every completed or errored attempt merges results per recipient into `recipient_outcomes_json`:
     - **All recipients `accepted` (zero `pending`, zero `rejected_retryable`, zero `rejected_permanent`):** marks the row `sent`, checks the account's Sent-copy policy (skipping the App `APPEND` when the provider automatically files Sent copies — e.g. Gmail/Fastmail/auto-Sent servers, where the server creates 1 copy — OR when the user disabled Sent uploads via `uploadSentCopy: false`, where a non-auto-filing server creates 0 copies), and when an App upload is configured on a non-auto-filing server, runs best-effort `\Sent` append **strictly bound to the submitting SMTP binding** (checks `submittedBindingId === account.vault_binding_id` and opens the dedicated `ImapFlow` connection with `expectedBindingId: submittedBindingId` on `tcp.bind_account`; if the account was rebound after SMTP acceptance or `tcp.bind_account` returns `BINDING_MISMATCH`, skips/defers the append rather than uploading the message and attachments into a different account; otherwise appends the RFC 5322 message with `Bcc` stripped via `imapflow.append(...)` so 1 copy appears in `\Sent`), and runs version-safe & UID-scoped draft cleanup:
       - **Local SQLite draft:** `DELETE FROM drafts WHERE id = ? AND version = ?` (only if still at the queued `draft_version`).
       - **Remote IMAP draft:** requires the complete persisted 4-tuple `(remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity)` loaded from the exact queued draft version; if any component is missing OR `remote_draft_binding_id` differs from the account's current `vault_binding_id` (for example after **Send with new account** switched the account to a different server/credential), skips/defers remote cleanup rather than risking deleting an unrelated message. When all four components are present and match, cleanup opens a **dedicated `ImapFlow` connection** passing `expectedBindingId: row.remoteDraftBindingId` to `tcp.bind_account` (so even a same-endpoint rebind during TLS handshake fails cleanly with `BINDING_MISMATCH` before authenticating), and holds `getMailboxLock(remote_draft_mailbox)` continuously from the `mailbox.uidValidity === remote_draft_uid_validity` check through the UID-scoped delete (`UIDPLUS` required: `client.capabilities.has('UIDPLUS')`, never falling back to mailbox-wide `EXPUNGE`). If `UIDPLUS`, the original binding, or the mailbox/UIDVALIDITY check fails, remote cleanup is skipped/deferred rather than issuing an unscoped or cross-account delete.
     - **Mixed / partial recipient outcomes (e.g. A `accepted`, B `rejected_retryable` `450`, C `rejected_permanent` `550`):** preserves every per-recipient outcome across attempts and NEVER removes the local or remote draft. Even if a subsequent B-only retry returns `info.rejected = []`, C remains `rejected_permanent` in `recipient_outcomes_json`, so the row stays `partial_failure` with C clearly visible as permanently undelivered.
     - **Transaction-wide `MAIL FROM` or `DATA` `4xx`/`5xx` reply (before body OR final `DATA` reply):**
       - **When `MAIL FROM` fails (`mailFromResult.code >= 400` or `err.command === 'MAIL FROM'`):** ignores any pipelined `RCPT` replies from this attempt (e.g. `503 need MAIL command`), applies the `MAIL FROM` reply (`4xx` -> `rejected_retryable`, `5xx` -> `rejected_permanent`, recording `smtpCode` and server reason) to EVERY recipient in `attemptRecipients`, retains earlier attempts' persisted outcomes for other recipients and keeps the source draft, and derives the Outbox row status from all persisted outcomes. For example, `MAIL FROM` `452` followed by pipelined `RCPT` `503` marks every targeted recipient `rejected_retryable` (`452`) so the row stays `queued` for retry; `MAIL FROM` `552` marks every targeted recipient `rejected_permanent` (`552` + server reason) so a first attempt settles to `failed` (or `partial_failure` if earlier recipients succeeded) and keeps the draft.
       - **When `MAIL FROM` succeeded (`2xx`) and `DATA` fails (initial `DATA` before `354` OR final `DATA` after body):** merges observed `rcptResults` first, applies the `DATA` reply (`4xx` -> `rejected_retryable`, `5xx` -> `rejected_permanent`, recording `smtpCode` and server reason) ONLY to recipients that passed `RCPT`, preserves earlier outcomes and the source draft, and derives the overall Outbox row status strictly from ALL persisted `recipient_outcomes_json` (`partial_failure` if any recipient is `accepted`, else `queued` if any recipient is `rejected_retryable` or `pending`, else `failed`):
         - Example 1 (initial `DATA` `554` before `354`, OR final `DATA` `554` after body, with `RCPT` A `250` and B `450`): A becomes `rejected_permanent` (`554` + server reason), B stays `rejected_retryable` (`450`, because B was excluded from `DATA`), row stays `queued` (NOT `failed`), and retry targets B alone.
         - Example 2 (`RCPT` A `250`, B `550`, then `DATA` `451`): B stays `rejected_permanent` (`550`), A becomes `rejected_retryable` (`451`), row is `queued`, and retry targets A alone.
     - **Aggregate error where every RCPT failed (`err.rejectedErrors` / `rcptResults`):** records each recipient's individual SMTP code (`4xx` -> `rejected_retryable`, `5xx` -> `rejected_permanent`); row status is derived from all persisted outcomes and retries are scoped strictly to `rejected_retryable` recipients.
     - **Known non-delivery (`phase === 'pre_data'` OR `phase === 'in_data_body'` before `\r\n.\r\n` could reach the server, e.g. connection drop halfway through a large attachment, without `5xx`/`EAUTH`):** merges observed `rcptResults` (retaining any `550` permanent RCPT failures) and marks eligible recipients retryable (`queued` / `partial_failure`) for automatic retry on reconnect.
     - **Permanent failure (`EAUTH`, or derived row state after merging `rcptResults` + `DATA` reply has zero `accepted` and zero `rejected_retryable`/`pending`):** marks `failed` (or `partial_failure` if earlier recipients were `accepted`).
     - **Ambiguous live send outcome (`phase === 'terminator_sent'` and socket close/timeout without an explicit SMTP `2xx`/`4xx`/`5xx` reply, regardless of `err.command`):** merges observed `rcptResults` (preserving any `550` RCPT failures) and marks the row `uncertain` (NEVER auto-retries blindly), surfacing explicit owner resolution (**Mark as sent** or **Send again**) in the Outbox UI.
4. **Crash / Restart Recovery (No Blind Duplicate Sends & Multi-Recipient Preservation):**
   - On worker startup (`lifecycle.startup`), any row left in `sending` across a crash/restart preserves its persisted `recipient_outcomes_json` and checks `\Sent` by `rfc822_message_id` **strictly on the attempt's recorded `vault_binding_id`** (`expectedBindingId: row.vaultBindingId` on `tcp.bind_account`; if the account was rebound or `BINDING_MISMATCH` / mailbox unavailability occurs, treats `\Sent` evidence as unavailable and preserves `uncertain` rather than querying a different account):
     - **First single-recipient attempt (`attempts === 1`, 1 total recipient, zero prior outcomes) AND found in `\Sent`:** transitions to `sent` and runs version-safe local + pinned-UID remote draft cleanup with zero re-send.
     - **Multi-recipient attempt OR retry attempt (`attempts > 1`) AND found in `\Sent`:** a `\Sent` copy from an earlier attempt (or from a mixed-recipient attempt) with the same `Message-ID` CANNOT prove all recipients of the current attempt succeeded. Preserves all known `recipient_outcomes_json`, transitions to `uncertain` (`last_error_code = 'SENT_COPY_RECIPIENTS_UNVERIFIED'`), and keeps unresolved recipients visible in the Outbox for explicit owner confirmation.
     - **Not found in `\Sent`:** absence from `\Sent` is NEVER treated as proof of non-delivery. Transitions to `uncertain` (`last_error_code = 'INTERRUPTED_UNCERTAIN'`), suppresses automatic retry, and prompts explicit owner resolution in the Outbox.
   - Rows durably in `queued` (known never to have entered `DATA`) auto-send on reconnect with zero loss.

### 4.5 Autoconfig Pipeline (`mail/M1-AUTOCONFIG`)

Follows Thunderbird for Android's `PriorityParallelRunner` order (matching `feature/autodiscovery`):
1. **Bundled Thunderbird ISPDB** (JSON snapshot built from Mozilla ISPDB XMLs, refreshed at release time) — instant, zero network latency, covers Gmail, Outlook/Hotmail/Live/Office365, Yahoo, AOL, iCloud, Fastmail, GMX, WEB.DE, mail.com, Zoho, and global providers.
2. **Provider HTTPS Autoconfig** (via brokered `http.fetch`):
   - `https://autoconfig.<domain>/mail/config-v1.1.xml?emailaddress=<email>`
   - `https://<domain>/.well-known/autoconfig/mail/config-v1.1.xml`
3. **MX-domain ISPDB + Autoconfig:** resolve `MX` for `<domain>` via `broker.dns.resolveMx`, extract base domain (e.g. `aspmx.l.google.com` -> `google.com`/`gmail.com`, `*.mail.protection.outlook.com` -> `outlook.com`), and look up ISPDB/autoconfig for the MX host domain.
4. **Microsoft Autodiscover** (when MX or domain hints Exchange/M365).
5. **DNS SRV (RFC 6186)** via `broker.dns.resolveSrv`:
   - `_imaps._tcp.<domain>` (preferred) -> fallback `_imap._tcp.<domain>`
   - `_submissions._tcp.<domain>` (preferred) -> fallback `_submission._tcp.<domain>`
6. **Manual entry:** shown only if steps 1–5 fail or user explicitly chooses manual edit. Both autoconfig discovery and manual setup enforce Mail's static manifest `capabilities.tcp.allowedPorts` (`143`, `465`, `587`, `993`, `2525` for IMAP/SMTP; `443` for HTTPS autoconfig/unsubscribe): discovered or entered ports inside that allowlist (including alternate STARTTLS submission port `2525`) propagate verbatim into `GrantAppAccount.tcp_endpoints` and `account.imap`/`account.smtp`, while any port outside the allowlist is rejected upfront during setup with `UNSUPPORTED_PORT` (never accepted and left to fail later at send time).

### 4.6 Provider Sign-in Matrix & Kernel-Owned OAuth Redirect Contract

OAuth endpoints and scopes verified against `thunderbird-android`'s `TbOAuthConfigurationFactory.kt`.
**Invariant:** Chariox Cloud NEVER hosts an OAuth callback endpoint and NEVER receives an authorization code, refresh token, or access token. Every provider uses a verified kernel-local return path captured directly by the user's kernel:

| Provider | IMAP / SMTP | Auth route | OAuth endpoints / scopes | Verified kernel-owned redirect contract | Notes |
|---|---|---|---|---|---|
| **Gmail / Google Workspace** | `imap.gmail.com:993` / `smtp.gmail.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://accounts.google.com/o/oauth2/v2/auth`<br>Token: `https://oauth2.googleapis.com/token`<br>Scope: `https://mail.google.com/` | **RFC 8252 ephemeral loopback:** `http://127.0.0.1:<ephemeral>/oauth/callback`. PKCE (`S256`). | Unverified Google app at M2 (warning screen, <=100 test users); restricted-scope verification started at sitting. App password bridges everyone until verification passes. `X-GM-EXT-1` enabled. |
| **Outlook.com / Hotmail / Live / Microsoft 365** | `outlook.office365.com:993` / `smtp.office365.com:587` (STARTTLS) | OAuth 2.0 (XOAUTH2) only | Auth: `https://login.microsoftonline.com/common/oauth2/v2.0/authorize`<br>Token: `https://login.microsoftonline.com/common/oauth2/v2.0/token`<br>Scopes: `openid profile email offline_access https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send` | **RFC 8252 loopback:** registered `http://localhost/oauth/callback` on Entra ID Mobile & Desktop public client; kernel binds `127.0.0.1:<ephemeral>` and requests `http://localhost:<ephemeral>/oauth/callback`. PKCE (`S256`), public client. | Basic auth off at Microsoft. Detect M365 IMAP-disabled / admin consent -> in-app guidance panel + `Question` card during agent setup; zero raw error text (`mail/M2-BLOCKED`). |
| **Yahoo Mail** | `imap.mail.yahoo.com:993` / `smtp.mail.yahoo.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.yahoo.com/oauth2/request_auth`<br>Token: `https://api.login.yahoo.com/oauth2/get_token`<br>Scope: `mail-w` | **Kernel-browser intercepted custom scheme** `com.chariox.mail://oauth2redirect` or fixed loopback `http://127.0.0.1:43188/oauth/callback`. **Fallback gate:** if Yahoo Portal rejects kernel-owned redirects, Yahoo OAuth stays `BLOCKED` and uses App Password. | Verified during Yahoo registration in `MAIL_SITTING.md`. |
| **AOL Mail** | `imap.aol.com:993` / `smtp.aol.com:465` (TLS) | OAuth 2.0 (XOAUTH2) or App Password | Auth: `https://api.login.aol.com/oauth2/request_auth`<br>Token: `https://api.login.aol.com/oauth2/get_token`<br>Scope: `mail-w` | Same verified kernel-browser custom-scheme or fixed-loopback contract and fallback gate as Yahoo. | Shares Yahoo developer platform. |
| **iCloud Mail** | `imap.mail.me.com:993` / `smtp.mail.me.com:587` (STARTTLS) | App-specific password | — | — | Apple offers no third-party OAuth; agent navigates `account.apple.com` in kernel browser, person confirms Apple ID 2FA on `popup_browser_region`, generated password stored in Vault + owner confirms `app_binding_permission`. |
| **Fastmail** | `imap.fastmail.com:993` / `smtp.fastmail.com:465` (TLS) | App password in v1 (OAuth & JMAP deferred to Post-v1) | *(Post-v1: `https://api.fastmail.com/oauth/authorize`)* | — | Fastmail third-party OAuth requires partner client registration; explicitly deferred to Post-v1 in `MAIL_PARITY.md` (`ACC-09b`). |
| **GMX / WEB.DE / mail.com** | `imap.gmx.net:993` / `mail.gmx.net:587` (via ISPDB) | Password / App password | — | — | Agent enables "POP3/IMAP Abruf" in webmail settings when IMAP returns disabled, raising live browser cards only for login/2FA/CAPTCHA. |
| **Zoho Mail** | `imap.zoho.com` (`.eu`/`.in`) `:993` / `smtp.zoho.com:465` | App password (OAuth Post-v1) | — | — | Region detected from MX/domain. |
| **Generic IMAP/SMTP** | Autoconfig / SRV / Manual | Password / App password | — | — | Includes self-hosted Dovecot+Postfix drill server. |
| **Proton Mail** | Out of v1 scope | — | — | — | See §9 "Decisions taken for Miguel". |

## 5. Agent Surface & Signed Declarations (`schemas/ui-actions.json`)

All actions follow `docs/APPS_V2_CONTRACTS.md` §8 and §9 (and `chariox-app-package`'s `[a-z][a-z0-9_]*` function-name rule):

| Action | Effect | Input summary | Output summary | Transcript / Undo / Gate |
|---|---|---|---|---|
| `mail_accounts` | `read` | `{}` | `{ accounts: [{ id, email, displayName, provider, status, unreadCount, sendPermitted }] }` | No secrets returned |
| `mail_search` | `read` | `{ query?, accountId?, folder?, from?, to?, unreadOnly?, starredOnly?, hasAttachment?, sinceMs?, beforeMs?, includeServer?, limit? }` | `{ messages: [{ id, threadId, accountId, folder, subject, from, dateMs, snippet, unread, starred, labels, hasAttachments }] }` | Scrubbed via `room_secret_observations` |
| `mail_read` | `read` | `{ occurrenceId? \| messageId? \| threadId?, markRead?, includeRawHeaders?, messageCursor?, messageLimit?, bodyOffset?, bodyLimit?, toOffset?, toLimit?, ccOffset?, ccLimit?, attachmentOffset?, attachmentLimit? }` | `{ threadId, messages: [{ id, occurrenceId, subject, from, to, toTotal, nextToOffset?, cc, ccTotal, nextCcOffset?, dateMs, textBody, textBodyTotalBytes, nextBodyOffset?, sanitizedHtmlExcerpt, attachments: [{ id, filename, contentType, sizeBytes, truncated? }], attachmentsTotal, nextAttachmentOffset? }], nextMessageCursor? }` | Resolves directly from notification `occurrenceId` or `messageId`; marks read only when `markRead: true`. **Actual-encoded serialized budget (`<= 192 KiB` per call, fitting inside the 256 KiB App view result limit even for multibyte/escape-heavy or > 48 KiB single-field metadata):** clips every individual projected metadata field by actual JSON-encoded UTF-8 bytes (`name <= 512 B`, `address <= 512 B`, `filename <= 1024 B`, `contentType <= 256 B`, `contentId <= 512 B`, setting `truncated: true` when clipped) so no single entry can exceed `~2.5 KiB` encoded JSON; measures `Buffer.byteLength(JSON.stringify(...), "utf8")` as each section (`to`, `cc`, `attachments`, `textBody`) is appended against per-section encoded byte caps (metadata sections <= 48 KiB combined, body slice <= remaining budget); and advances independent continuations (`nextToOffset`, `nextCcOffset`, `nextAttachmentOffset`, `nextBodyOffset`, `nextMessageCursor`) by the exact entries/UTF-8 bytes emitted, guaranteeing forward progress past any oversized entry onto subsequent entries with zero skips or replays. **Thread vs per-message resumption:** on `threadId` queries, `messageCursor`/`nextMessageCursor` pages strictly across messages (ignoring section offsets on multi-message queries so every message in a thread page starts at offset `0`); whenever one or more messages in a thread page are curtailed (`nextBodyOffset`, `nextToOffset`, `nextCcOffset`, or `nextAttachmentOffset` present), the caller resumes each curtailed message independently by invoking `mail_read` with that message's `messageId` and its own section offsets. |
| `mail_attachment_stage` | `write` | `{ uploadId?, filename, contentType, disposition, contentId?, offset, dataBase64 (<=256 KiB), final }` | `{ uploadId, bytesReceived, part? }` | Streams attachments > 512 KiB into `data/blobs/` inside bounded worker frames (`<= 1 MiB`) and returns a `stagedPartId` for `mail_draft` |
| `mail_draft` | `write` | `{ accountId, identityId?, replyTo?, to, cc?, bcc?, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent?, hideTimezone?, textBody?, htmlBody?, replyToMessageId?, replyAll?, parts?: [{ stagedPartId, filename, contentType, disposition, contentId? }] }` | `{ draftId, draftVersion, sendSnapshot }` | Saved to SQLite + IMAP Drafts (pinning `vaultBindingId` and `(remote_draft_binding_id, remote_draft_mailbox, remote_draft_uid, remote_draft_uid_validity)`); all attachments use `stagedPartId` (zero inline base64) and total serialized JSON response is capped at `<= 192 KiB` BEFORE saving (fitting inside the 256 KiB App view bridge result limit and 1 MiB worker IPC frame limit); Undo deletes draft |
| `mail_send` | `person_confirmed` | **Complete immutable structured snapshot required (never a bare `draftId`):** `{ accountId, identityId, vaultBindingId, from, replyTo?, to, cc, bcc, subject, inReplyTo?, references?, dispositionNotificationTo?, hideUserAgent, hideTimezone, textBody, htmlBody?, parts: [{ id, filename, contentType, disposition, contentId?, sizeBytes, sha256 }], draftId?, draftVersion?, messageDigest }` | `{ outboxId, sent, queuedOffline, status, messageId }` | `confirmationView: "mail_send_preview"` renders summary within the 480×320 inert protected region (`From`, `Reply-To`, `To`, `Cc`, `Bcc`, `Subject`, attachments, body preview). **Full-message inspection:** M1 adds `InspectAppConfirmationInput { interaction_id, offset, limit }` backed by the exact kernel-held confirmed `input` bytes AND registers `app_view_confirmation.copy.inspect_full_input = "Inspect full input"` in `docs/runtime-card-types.json` so users can scroll 100% of recipients, attachments, and body before Confirm. `standing: { class: "send_message", account: "accountId" }`. Runs without a new card only under an active owner `GrantAppStanding(send_message, accountId)` or live `/sudo` task (`APP-CONFIRM-01`). |
| `mail_move` | `write` | `{ messageIds, targetFolder }` | `{ moved, undoToken }` | Logged in Room transcript; Undo restores prior folder |
| `mail_flag` | `write` | `{ messageIds, read?, starred? }` | `{ updated, undoToken }` | Logged in Room transcript; Undo restores prior flags |
| `mail_label` | `write` | `{ messageIds, add?, remove? }` | `{ updated, undoToken }` | Gmail `X-GM-LABELS` or IMAP keywords; Undo reverses |
| `mail_archive` | `write` | `{ messageIds }` | `{ moved, undoToken }` | Moves to Archive folder; Undo restores prior folder |
| `mail_delete` | `write` | `{ messageIds }` | `{ moved, undoToken }` | **Strictly recoverable:** moves to Trash only (no `permanent` parameter); Undo restores from Trash |
| `mail_delete_permanent` | `person_confirmed` | `{ messageIds }` | `{ deleted }` | Separate gated action for permanent expunge (`confirmationView: "mail_delete_permanent_preview"`, no standing bypass). Prompts via `app_view_confirmation` by default; preserves live `/sudo` owner consent. |
| `mail_unsubscribe` | `approval` | `{ messageId }` | `{ unsubscribed, method, status }` | Uses RFC 8058 one-click POST or link fallback. Prompts via `app_view_action` by default. |

**Agent-driven account onboarding:**
When a person says "add my Gmail / iCloud / Fastmail / Outlook":
1. Agent invokes `mail_setup_discover { email }` (`effect: "read"`) to determine provider, IMAP/SMTP settings, and auth method (`oauth2` vs `app_password`).
2. For `oauth2`: kernel starts the provider's kernel-owned OAuth PKCE flow in the kernel browser; login/2FA/consent renders via registered live browser cards (`popup_browser_region` / `owner_handoff_*`). Once consent completes, the kernel captures the authorization code locally, exchanges it directly, stores the refresh token in Vault, and raises `app_binding_permission` for the owner to authorize `GrantAppAccount`.
3. For `app_password`: either (a) the agent navigates the provider's security settings in the kernel browser, raising live browser cards only for sign-in/2FA/CAPTCHA, and captures the generated password via `credential_secret_capture`, OR (b) asks the person via `vault_secret_request`. The owner approves `app_binding_permission` to execute `GrantAppAccount`. Secrets never enter model context.

## 6. UI Architecture (Desktop, Web & Phone)

- **Host:** One client-rendered App view hosted via `app-view-host` (PR #1907) inside the new Cloud shell (c#923 dock tile with unread badge + c#928 agents panel).
- **Visual language:** Reuses Chariox design tokens (`apps/web/src/styles/tokens/*`: `--page`, `--surface`, `--surface-raised`, `--text`, `--muted`, `--line`, `--space-*`, `--radius-*`, `--text-*`, `--actor-*`, `--color-*`) and follows `apps/web/src/design-system/*` geometry (`--control-height`, `--radius-md`, crisp hairline borders, monochrome foundation with semantic status hues). Light and dark skins both work at DPR 1 and DPR 2.
- **Responsive layout:**
  - **Desktop (`>= 1024px`):** 3-pane layout — Account & Folder rail | Message/Thread list | Reader / Composer pane (plus collapsible Triage / Agent activity drawer in M5).
  - **Medium (`768px–1023px`):** 2-pane layout (collapsible folder drawer + list + reader split or slide-over).
  - **Phone (`< 768px`, M4):** Single-pane navigation stack aligned with the `uimobile` phone plan — Drawer (accounts + folders) -> Thread list (with configurable swipe actions & pull-to-refresh & compose FAB) -> Thread reader -> Full-screen composer. Touch targets `>= 44px`.
- **HTML rendering safety:** Every HTML email renders inside `<iframe sandbox="" referrerpolicy="no-referrer" srcdoc="...">` with strict CSP (`default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:; font-src data:`). External links open via `chariox.host.openLink` (`app_open_link`) with confirmation if deceptive. Remote images are stripped/blocked until the user clicks "Load once" or "Always allow for <sender>".
- **State preservation across App updates:** Composer registers `chariox.view.beforeUpdate` (Apps v2 §8) to flush unsaved draft changes to SQLite/web storage before reload.

## 7. Protocol Change Plan (AGENTS.md Protocol Change Rule)

- **M0 (this PR):** Docs only. Zero protocol changes.
- **M1:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for:
  - `RequiredFeature::TcpTls` and `Capabilities.tcp` in `chariox-app-package`;
  - generalized Vault-backed account binding (`GrantAppAccount` carrying optional `auth_kind` and `tcp_endpoints`, plus `vault_binding_id` on `AppAccountSummary`);
  - `InspectAppConfirmationInput` / `AppConfirmationInputChunk` (paginated full-input inspection for `app_view_confirmation` cards exceeding 4,096 bytes), together with registering `copy.inspect_full_input = "Inspect full input"` on `app_view_confirmation` in `docs/runtime-card-types.json` and regenerating `packages/kernel-client/src/runtime-card-types.ts`.
- **M2:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) only if OAuth account-auth start/status requests add new `LocalDaemonRequest` variants.
- **M5:** Bump `LOCAL_DAEMON_PROTOCOL_VERSION` (+1) and rehash snapshots for `StandingClass::SendMessage` and optional `repo` on `GrantAppStandingRequest` (if not already landed in M1).

## 8. Phases & Live Validation Matrix (`mail/*`)

Every code PR runs its phase's cells live on that exact PR head on a rented `boat.dev` machine (kernel built from PR head with `--source-commit` check + Cloud web app dev server + enrolled kernel). Until Miguel's final sitting, provider-independent cells run against a self-hosted Dovecot + Postfix + local autoconfig/SRV stack on the drill boat, and agent cells run with a scripted stand-in agent (`PASS (stand-in)`) exercising the exact `chariox.app_view_*` and `chariox.notification.*` paths.

| Cell | Phase | Pre-sitting live drill target | Sitting live drill target | Pass criteria |
|---|---|---|---|---|
| `mail/M0-DOC` | M0 | Docs review clean + source-ref & card-registry verification | Miguel reviews M0 in sitting | `docs/MAIL.md`, `docs/MAIL_PARITY.md`, `docs/MAIL_SITTING.md` review-clean; `chariox/live-drill` recorded |
| `mail/M1-ADD-APPPW` | M1 | Self-hosted IMAP/SMTP + Vault app-password + `app_binding_permission` (`PASS (stand-in)` local; iCloud/Fastmail `BLOCKED (sitting)`) | iCloud / Fastmail end-to-end with real agent + 2FA card + owner binding approval | Account added with no manual server typing; owner approves binding; secret only in Vault |
| `mail/M1-AUTOCONFIG` | M1 | 5 providers covering bundled ISPDB (Gmail, Fastmail, GMX), HTTPS autoconfig (local), DNS SRV (local, including STARTTLS submission on port `2525` + unsupported-port rejection check) | Same | All 5 resolve IMAP+SMTP host/port/TLS with zero manual typing; discovered/configured alternate submission port `2525` propagates to `GrantAppAccount.tcp_endpoints` and sends via STARTTLS, while an unsupported port (e.g. `2526`) is rejected upfront with `UNSUPPORTED_PORT` during setup |
| `mail/M1-SYNC-PUSH` | M1 | Self-hosted Dovecot + Postfix | Real provider + self-hosted | New mail appears <= 10 s via `imapflow` IDLE; read/star flags sync both ways; restart resumes incrementally (`UIDVALIDITY`/`MODSEQ`); sparse-UID reconnect case (including a mailbox where `mailbox.qresync === false` / `NOMODSEQ`) where a second IMAP client expunges one message during disconnect verifies ONLY the expunged message is removed from local cache & FTS5 while live messages survive |
| `mail/M1-SEND` | M1 | Self-hosted Dovecot + Postfix (direct TLS 465 & STARTTLS-only 587) | Real provider | Stage multiple attachments (including > 1 MiB) via bounded `mail_attachment_stage` chunks and verify the `<= 192 KiB` serialized draft response budget (including an escape-heavy / 300 KiB body rejected before saving with zero orphan draft, fitting cleanly under the 256 KiB App view result limit) -> `mail_draft` -> `mail_send` via `nodemailer` over `BrokerSocket` on BOTH direct TLS (465, `{ connection, secured: true }`, single TLS handshake + single `tcp.bind_account`) and STARTTLS-only (587, `{ connection, secured: false }`, single `tcp.upgrade_tls` + single `tcp.bind_account` before `AUTH`) -> appears intact in server Sent; reply sets `In-Reply-To`/`References` and threads cleanly; mixed RCPT result (A `accepted`, B `450` temporary, C `550` permanent) preserves per-recipient outcomes across attempts, keeps source draft, and when B-only subset retry succeeds (`info.rejected == []`), C remains `rejected_permanent` (`partial_failure`, NOT `sent`); `mail_send` confirmation rejects modified draft (`DRAFT_VERSION_MISMATCH`), and oversized confirmation payload (> 8 KiB) is inspectable via `runtimeCardCopy.app_view_confirmation.inspect_full_input` + `InspectAppConfirmationInput` before Confirm |
| `mail/M1-EVENT-AGENT` | M1 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex (`ma.gutierrez`) agent | Incoming mail emits `mail_received`, wakes subscribed agent, agent labels + drafts reply, both visible in Room transcript with Undo. Dual-folder collision check: two folders with identical `UIDVALIDITY` and `UID` emit distinct `occurrenceId`s and both wakes open their exact messages via `mail_read { occurrenceId }`. Also exercises: (a) a > 300 KiB plain-text message; (b) a single message with both `to` and `cc` heavily populated (multibyte/escape-heavy metadata where the byte budget curtails `to` and `cc` at different counts) plus an oversized (> 64 KiB filename) attachment entry followed by a normal attachment entry; and (c) a multi-message thread (`threadId`) where >= 2 messages are curtailed on the same thread page and each is resumed independently via `mail_read { messageId, bodyOffset, ... }`, verifying every original entry in `to`, `cc`, `attachments` (including the oversized entry marked `truncated: true` and the following normal entry), and each thread message body is read exactly once within `<= 192 KiB` per page. |
| `mail/M1-OFFLINE` | M1 | Self-hosted (network paused/dropped; non-auto-Sent, auto-Sent, non-UIDPLUS & second IMAP client fixtures) | Same | Compose offline -> persisted in SQLite Outbox (`queued` with approved `vault_binding_id`, `draft_version`, and the complete persisted 4-tuple `(remote_draft_binding_id, remote_draft_mailbox, remote_draft_uid, remote_draft_uid_validity)` loaded from that exact `drafts` row) -> edit/autosave draft v2 locally & remotely, and remap Drafts folder -> survives kernel restart -> v1 auto-sends via `nodemailer` on reconnect with zero loss, honors account Sent-copy policy across three distinct cases (1 server-created copy with auto-Sent enabled, 0 copies when `uploadSentCopy: false` on the non-auto-Sent fixture, and 1 App-uploaded copy via `expectedBindingId` when `uploadSentCopy: true` on the non-auto-Sent fixture), holds a dedicated-connection `getMailboxLock(remote_draft_mailbox)` across `UIDVALIDITY` check and `UIDPLUS` delete even under a concurrent folder selection on another operation (and skips unscoped `EXPUNGE` when `UIDPLUS` is absent so unrelated `\Deleted` messages survive), AND verifies via a second IMAP client that draft v2 survives intact. Rebind & saved-draft guards: (a) rebinding the account between confirmation approval and enqueue, while a row is `queued` offline, after a partial delivery, OR on the same host/port AFTER the App's pre-dispatch comparison and BEFORE `tcp.bind_account` socket authentication (`BINDING_MISMATCH`) transitions to `paused_rebind` (persisted across restart) with **zero** authenticated SMTP delivery until owner confirms, and zero delivery if owner discards; (b) reopening a saved draft after a restart + account rebind or Drafts remap before enqueue preserves the draft version's persisted `(remote_draft_binding_id, remote_mailbox, remote_uid, remote_uid_validity)` (and defers remote cleanup if incomplete or mismatched); (c) confirming **Send with new account** on a rebound server with colliding mailbox names and UID tuples — including a same-endpoint rebind during the remote draft cleanup TLS handshake — skips remote draft cleanup via `remote_draft_binding_id` + `tcp.bind_account { expectedBindingId }`, leaving unrelated messages on the new server untouched; (d) rebinding the account AFTER SMTP acceptance on binding A and BEFORE `\Sent` IMAP append skips/defers the append via `expectedBindingId` (never uploading the sent message or attachments to binding B), and startup `\Sent` crash lookup also passes the attempt's `vault_binding_id` as `expectedBindingId` (preserving `uncertain` if rebound/unavailable); (e) offline IMAP mutations (`pending_ops`: delete/move/flag) persist `(source_binding_id, source_folder, source_uid_validity, uids)` and on reconnect check `source_binding_id`, pass `expectedBindingId` on a dedicated connection, and hold `getMailboxLock(source_folder)` across the `UIDVALIDITY` check and UID op — verifying that rebinding to a replacement server with colliding `UIDVALIDITY` + `UID` marks the queued mutation `stale_binding` with zero cross-account delete/move. Phase & RCPT-tracked live error + crash recovery: (1) `MAIL FROM` `552` settles every targeted recipient to `rejected_permanent` with the server reason (`failed`, draft preserved) and `MAIL FROM` `452` followed by pipelined `RCPT` `503` replies gives `MAIL FROM` precedence so every targeted recipient becomes `rejected_retryable` and the row stays `queued` for retry; (2) A passes `RCPT` `250`, B gets `RCPT` `550`, then `DATA` returns `451` -> B stays `rejected_permanent` and retry targets A alone; (3) A passes `RCPT` `250`, B gets `RCPT` `450`, then initial `DATA` (before `354`) OR final `DATA` returns `554` -> A becomes `rejected_permanent` with server reason, B stays `rejected_retryable`, row stays `queued` (NOT `failed`), and retry targets B alone; (4) socket drop halfway through a large body BEFORE `\r\n.\r\n` (`phase === 'in_data_body'`) retains any `550` RCPT failures and auto-retries eligible recipients, while socket close/timeout AFTER `\r\n.\r\n` (`phase === 'terminator_sent'`, even with `command: 'CONN'`) transitions to `uncertain` with zero blind auto-retry; (5) first single-recipient interrupted `sending` row found in `\Sent` reconciles to `sent` without re-sending, while absent-from-`\Sent` transitions to `uncertain` (no duplicate); (6) multi-recipient or retry (`attempts > 1`) crash with a `\Sent` copy preserves per-recipient outcomes and marks `uncertain` (`SENT_COPY_RECIPIENTS_UNVERIFIED`) so unresolved recipients remain visible in Outbox |
| `mail/M1-SECRETS` | M1 | Self-hosted + full kernel home grep + dual-port TLS probe | Real provider + OAuth | Recursive grep of kernel home (excluding encrypted `vault.db`), logs, SQLite, transcripts, and agent context finds zero plaintext passwords/tokens. Unbound port on the same host is refused (`ENDPOINT_NOT_BOUND`) by `tcp.bind_account` without touching Vault |
| `mail/M2-MS-OAUTH` | M2 | `BLOCKED (sitting)` (mock OAuth token-refresh test passes on boat) | Outlook.com + M365 tenant | Agent-driven OAuth (`http://localhost` loopback PKCE) with consent card + owner binding approval; IMAP/SMTP XOAUTH2 works; refresh token renews access token cleanly |
| `mail/M2-YAHOO-OAUTH` | M2 | `BLOCKED (sitting)` | Yahoo + AOL | Kernel-owned redirect contract verified during registration; IMAP/SMTP XOAUTH2 works (or explicitly marked `BLOCKED` -> app password if portal rejects kernel-local redirects) |
| `mail/M2-GMAIL-OAUTH` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` via unverified Chariox Google app | Loopback PKCE + warning screen accepted on card + owner binding approval; IMAP/SMTP XOAUTH2 + `X-GM-*` labels work |
| `mail/M2-GMAIL-APPPW` | M2 | `BLOCKED (sitting)` | `arroba.fortytwo@gmail.com` | Agent-created app password with 2FA card + owner binding approval; password only in Vault |
| `mail/M2-BLOCKED` | M2 | Simulated M365 IMAP-blocked response on boat + `BLOCKED (sitting)` for live M365 tenant | Real M365 tenant with IMAP disabled | Clear in-app guidance panel (and registered `Question` card during agent setup); zero raw IMAP/OAuth error text; zero unregistered card types |
| `mail/M3-PARITY` | M3 | Self-hosted + Playwright visual audit | Same | Every M3 row in `MAIL_PARITY.md` verified on web, Light & Dark, DPR 1 & 2 with screenshots |
| `mail/M3-SEARCH` | M3 | Self-hosted (multi-account) | Same + real accounts | Local FTS5 + IMAP server-side search across multiple accounts with structured filters |
| `mail/M3-REMOTE-IMG` | M3 | Self-hosted + local tracking-pixel HTTP trap | Same | Zero requests hit pixel server by default; "Always allow for sender" loads images for that sender only and persists |
| `mail/M4-PHONE` | M4 | Self-hosted + mobile viewport (`390x844`, `uimobile` plan) | Same + real device/mobile check | Phone flows, swipe actions, notification actions, offline compose/sync verified with screenshots |
| `mail/M5-RULES` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Standing rule ("file receipts" / "draft replies to X") fires on new mail and survives kernel restart |
| `mail/M5-SEND-PERM` | M5 | Self-hosted + scripted stand-in agent (`PASS (stand-in)`) | Real Codex agent | Without permission: `mail_send` blocked on `app_view_confirmation` card; with owner `GrantAppStanding(send_message, account)`: sends autonomously and logs audit trail; under live `/sudo` task: preserves `APP-CONFIRM-01` owner consent without extra card |

## 9. Decisions Taken for Miguel

Per the owner's Chariox Mail plan (§7 and §8, area M rows 856–859), implementation does not stop for open product decisions. The recommended options below are adopted and recorded here for Miguel to confirm or reverse in the final sitting:

1. **Proton Mail -> Out of v1 scope.**
   - *Rationale:* Proton Mail requires Proton Mail Bridge running locally on the host with its own login/keychain lifecycle; it cannot work on phones or managed kernels without sidecar Bridge management. Users who already run Bridge locally can still add it as a generic IMAP/SMTP account if local loopback is explicitly permitted, but Chariox does not bundle or market Proton Bridge in v1.
   - *Reversibility:* Adding a Bridge preset later requires only an autoconfig profile + explicit localhost allowance.
2. **OpenPGP -> Deferred to post-v1 (after M5).**
   - *Rationale:* Thunderbird for Android delegates OpenPGP to an external Android app (OpenKeychain) over Android IPC, which does not exist on web/desktop/kernel. Building key management, WKD/Autocrypt, and MIME PGP verification cleanly inside Vault + Mail App is a standalone milestone and should not delay core mail + OAuth + phone + agent parity.
   - *Reversibility:* MIME pipeline and message headers preserve `multipart/encrypted` / `multipart/signed` parts cleanly so OpenPGP can plug in later without schema migration.
3. **Fastmail OAuth -> Deferred to post-v1 (app password in M1).**
   - *Rationale:* Fastmail requires partner registration for third-party OAuth client IDs (`TbOAuthConfigurationFactory.kt` uses Mozilla's partner client ID), whereas Fastmail app passwords already support scoped IMAP+SMTP immediately with zero registration blocker.
   - *Reversibility:* Fastmail OAuth + JMAP can be added cleanly once Chariox registers as a Fastmail partner.
4. **Local database in Node worker -> Node 24 built-in `node:sqlite` (`DatabaseSync`).**
   - *Rationale:* Runs natively inside the PR #1906 contained Node.js 24 LTS worker with zero native C++ addon builds, full FTS5 support, and identical behavior on Linux and macOS.
5. **Secret handling for IMAP/SMTP -> Generic kernel `tcp.bind_account` placeholder injection over `BrokerSocket`.**
   - *Rationale:* Lets unmodified `imapflow` and `nodemailer` authenticate with Vault-stored passwords and OAuth tokens without plaintext credentials ever entering Node worker memory, SQLite, logs, or model context.
6. **Pre-sitting drill mail server -> Dovecot + Postfix + local DNS/autoconfig on each boat.dev drill sandbox.**
   - *Rationale:* Exercises real IMAP4rev1 IDLE, CONDSTORE, QRESYNC, `SPECIAL-USE`, MIME attachments, SMTP submission with STARTTLS/TLS, and RFC 6186 SRV + HTTP autoconfig without depending on external providers or Miguel's sitting.
7. **Queued outbox rows when an account is rebound -> Pause (`paused_rebind`) awaiting explicit owner confirm or cancel.**
   - *Rationale:* Rebinding an account changes its underlying `vault_binding_id`/credentials (and already invalidates standing send permissions). Pausing pre-existing `queued` rows prevents silently transmitting a message composed under old credentials through a rebound account while avoiding silent data loss; the owner can confirm Send or Discard in the Outbox (covered in `mail/M1-OFFLINE`).
   - *Reversibility:* Miguel can switch the default to automatic cancellation during the final sitting.

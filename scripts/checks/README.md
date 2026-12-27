<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Rule checks

`pnpm lint:rules` (part of `pnpm lint`) turns rules that a text scan can decide into checks. A failure is one line: `file:line: what is wrong. Root fix: ... Rule: ...`.

```sh
node scripts/checks/run.mjs [--only name,name] [--root dir]
node scripts/checks/run.mjs --shrink    # lower counts and delete entries whose violations are gone
node --test scripts/checks/*.test.mjs   # each check plants a violation in a throwaway repository
```

| Check | Rule | Root fix |
|---|---|---|
| `no-provider-sdk` | Runtime rule 2: providers run only through their official tools | drive the provider through its CLI, local server or documented hook and delete the SDK dependency |
| `relay-isolation` | Runtime rule 3: the relay only carries encrypted traffic and never inspects a payload | keep payload parsing, decryption and session logic in the kernel or shared protocol |
| `no-kernel-credential-fetch` | Runtime rule 8: no kernel depends on another kernel after installation | transfer the credential once as an owner-started copy and let the receiving kernel use its own; then delete the peer message, or name an install-time transfer in `TRANSFERS` |
| `hosted-wss` | Runtime rule 6: hosted connections use `wss://` behind Caddy | put the endpoint behind Caddy and configure the `wss://` URL (`ws://` is for loopback only) |
| `protocol-shape-needs-version` | Protocol changes: a changed serialized shape needs the version bump and the snapshot | raise the constant, run `pnpm protocol:generate`, update the snapshot under `protocol_shapes/` |
| `protocol-hashes-rehashed` | Protocol changes: a bump updates the snapshot and hash tests | run `pnpm protocol:rehash` (through `cargo-slot.sh` like any cargo job) and commit the rewritten tests and `fixtures/protocol-hash-pins.json` |
| `provider-registry-synced` | One provider registry: `fixtures/provider-registry.json` and generated doc blocks are derived from `apps/kernel/base/src/provider/descriptors.rs` | run `pnpm provider-registry:generate` and commit `fixtures/provider-registry.json` and refreshed doc blocks |
| `retired-names` | Names the owner retired are never written | use the current name; rename in files you touch |
| `slice-image-closure` | A module a slice entrypoint imports must be in the slice image | add the `COPY` line to `apps/kernel/slice-linux-docker/docker/Dockerfile` |
| `agent-tools-on-demand` | no agent tool is exposed unless needed: `apps/kernel/agent_upfront_tools.json` is the one list of tools a provider's agent holds before its first call (Cloud: not applicable, it has no agent runtime tools) | leave the tool deferred (tool search / `chariox.tools.find`), or add `budget raised: agent_upfront_tools.<provider>.<role>: <why>` to a commit message and get it approved in review |
| `perf-budget-tighten-only` | `docs/PERFORMANCE_BUDGETS.md`: performance budgets only tighten | bring the number back under the budget, or add `budget raised: <id>: <why>` to a commit message and get it approved in review |
| `tracked-state` | State, logs and recordings never live in a repository | `git rm` it and keep it under `~/.chariox/dev/<task>/` |
| `project-id-required` | Rooms always live under a Project: a Room is built with a non-empty `ProjectId`, required in storage and protocol | build the Room with `ProjectId::new` where the id enters the kernel; keep `project_id` required (no `Option`, no default, no empty-then-assign) |
| `commit-message-rules` | Commits: no Co-Authored-By lines, no agent or model attribution | reword the commit to a plain summary and force-push the branch with `--force-with-lease` |
| `no-dead-code-allow` | Writing clean code: delete dead code in the same change | delete the unused item or use it; no `#[allow(dead_code)]` or `unused` allowance |
| `no-legacy-read-paths` | Development stage: no shims or legacy read paths | delete the old name, serde alias or fallback and re-provision old kernels |
| `no-empty-catch` | Writing clean code: fail clearly, never silently | handle or log the error, or comment why ignoring it is safe |
| `no-full-snapshot-on-read-path` | `docs/PERFORMANCE_BUDGETS.md`, Kernel: a read request does not build a full Room snapshot | read the stored Room with `session_with_agents` (or a narrower store read) |
| `no-spawn-in-periodic-loop` | `docs/PERFORMANCE_BUDGETS.md`, Kernel: a periodic loop does not start a subprocess on its ticks | read the value from the kernel itself (/proc, a subscription, a cached value), or start the child once outside the loop |
| `no-polling-where-subscription` | `docs/PERFORMANCE_BUDGETS.md`, Kernel: no fixed-interval polling of a read the kernel pushes | react to the kernel event that carries the change and read once on it |
| `no-provider-name-list` | One provider registry (row 906): the kernel provider table is the only list of providers | read the provider registry (kernel provider table / provider_commands) |
| `no-test-support-in-release` | The Cargo feature `"test-support"` opens test helpers in `chariox-kernel-base` and is never on in a released program | enable `"test-support"` only under `[dev-dependencies]` and never in default/non-test features, normal dependencies, or release build commands |
| `no-test-support-behavior-flip` | The Cargo feature `"test-support"` may add test hooks, never change what the started kernel binary does | keep test-only code behind `#[cfg(any(test, feature = "test-support"))]` and decide runtime behavior with `is_test_harness()` (replace dual-value constants with small functions beside their use) |
| `kernel-test-groups` | Every unit test in `apps/kernel/src` belongs to exactly one `test-group-*` feature matching its module path, and CI covers every kernel crate and test group once | gate each `#[cfg(test)]` module with its module's `test-group-*` feature and wire every kernel crate and test group into `.github/workflows/ci.yml` and `scripts/ci/run-rust-tests.py` |
| `ui-polish-tokens` | UI token & contrast floor (row 1600): base font >= 14px, sub font >= 12px, interactive icons/chevrons >= 14px, WCAG AA contrast (>= 4.5:1 text, >= 1.6:1 borders), preserved typographic hierarchy | update the token default in `registry.ts` / `built-in.ts` or the shared component rule in `packages/ui-shell/src/terminal-os/` |
| `ui-type-scale` | UI type-scale gate (row 1257 / row 1600): `font-size` in `packages/ui-shell/src/` uses approved `--ui-text`/`--ui-text-small` (and `--ap-*` inside `terminal-os/`) tokens with no sub-12px tokens, inline `fontSize` literals, or mid-word tile breaks | use `var(--ui-text)` / `var(--ui-text-small)` (or `--ap-*` in `terminal-os/`) and remove inline `fontSize` literals |
| `ui-notice-origins` | Action notices belong only to user actions (row 1600): only `shell-toasts.tsx` renders `<Toast>` and background effects/subscriptions never emit `"user-action"` notices | route user-initiated notices through the shell notice context and log background read errors via `reportBackgroundReadError` |

## Architecture rules

Each core rule of `AGENTS.md` has one check that fails the build with the file, the line and the root fix:

| Rule | Check | Where it runs |
|---|---|---|
| Rule 8: no runtime credential or config fetch from another kernel | `no-kernel-credential-fetch` | `pnpm lint:rules` |
| Rule 3: the relay never inspects payloads | `relay-isolation` | `pnpm lint:rules` |
| Rule 4: Cloud never proxies runtime traffic | `no-runtime-proxy` (same runner, `chariox-cloud`) | `pnpm lint:rules` in `chariox-cloud` |
| Rule 2: no provider SDKs | `no-provider-sdk` | `pnpm lint:rules` |
| Rule 7: no Cloud-only features in OSS | `scripts/oss-boundary-guard.mjs` | `pnpm lint` (before `lint:rules`) |

## Allow lists

`scripts/checks/<name>.allow.json` holds today's violations as `{path, count, why}`. The lists use the shared ratchet in `scripts/lib/ratchet.mjs`, the same one the OSS boundary guard uses:

- a file may keep at most its listed count; a new violation anywhere else is red;
- an entry that is not in the list at the merge base is red (CI sets `CHARIOX_BOUNDARY_BASE`; CI without a base fails);
- a count that fell, or a file with no violation left, is red until `--shrink` lowers or deletes it.

The rule runner prints the commit it uses. It uses `CHARIOX_BOUNDARY_BASE` when set, or the merge base of `HEAD` and `origin/main`. If the remote-tracking reference is missing, it fetches `main` from `origin`.

A check with an empty list holds the rule everywhere. `protocol-shape-needs-version`, `perf-budget-tighten-only`, `agent-tools-on-demand` and `commit-message-rules` have no list: their ratchet is the diff against the merge base.

## Adding a check

Add `<name>.mjs` exporting `{name, why, rule, rootFix, scan(ctx)}` (`scan` returns `{file, line, what}`; `ctx` offers `files`, `read`, `size`, `grep`, `diff`), run `node scripts/checks/run.mjs --init --only <name>` to write its list from today's tree, and add `<name>.test.mjs` with a planted violation using `scripts/lib/check-fixture.mjs`. Add its row above.

## Limits

- `protocol-hashes-rehashed` compares `fixtures/protocol-hash-pins.json` with the two protocol constants; it does not recompute a hash, so a hand-edited pins file passes it and the protocol tests are the judge.
- `provider-registry-synced` parses `PROVIDERS` directly from `apps/kernel/base/src/provider/descriptors.rs` and compares `fixtures/provider-registry.json` and every `<!-- provider-registry:start/end -->` block in tracked `.md` files against the rendered output.
- `protocol-shape-needs-version` reads public fields, enum variants, the fields inside variants and `#[serde(` lines of `apps/kernel/(base/)src/local/api/types*` and `transport/relay_peer*`. A moved field nets to nothing, also between modules or kernel halves of the same protocol, and widening Rust visibility (`pub(crate)` -> `pub`) is not a wire change. An intra-kernel type path move (`crate::old::T` -> `crate::new::T`) nets out only when the old module no longer declares `T` and the new module declares `T` with the exact same serialized shape; external crate paths are never rewritten. The constant must be higher at the head than at the merge base (or at `main` when the PR targets a non-`main` branch such as a union branch), not just touched. It requires the snapshot update for the local protocol only.
- `no-kernel-credential-fetch` reads the variants of `RelayPeerRequest`, `RelayPeerResponse`, `RelayPeerEvent` and the `Peer*` enums in `apps/kernel/(base/)src/transport/relay_peer*.rs` (comments, literals and test items hidden). A variant is red when its name has `Credential`, `Secret` or `Vault`, or a field type has `Credential`, `Secret`, `Vault` or `Token` in its name. An expiry-only `*VaultLocked { expires_at_ms: u64 }` response reports locked state and is not a credential message; requests, events and responses with any other payload still scan. A credential that crosses on another wire (a local API, a file, a type that hides its name) is not seen. `TRANSFERS` in the check names the install-time transfers (provider account copy, managed slice token install); adding a name there is a code change the reviewer reads, and a variant that is not an owner-started copy does not belong in it. `NAMED_EXCEPTIONS` holds the run-time uses the owner decided are allowed (row 581, Miguel 11-25): a leased agent is the home kernel's agent operating in a worker, so it uses the home Vault and Project Environment at run time through the home (`ResolveHomeCredentialSecret`, `InvokeHomeCredentialTool`, `CaptureForHomeVault`, `PullProjectEnvironmentSecret` and their responses), and a managed slice refreshes its relay token through its home (`ManagedSliceRelayTokenRefreshed`); provider logins still transfer at install (rows 577, 582). Only an owner decision adds a name there.
- `relay-isolation` reads relay Cargo manifests and relay production Rust. Besides the dependency rules, a statement that names `ciphertext` (the relay's payload field) next to a parser, text decoder, search or log call is red; `ciphertext.len()`, base64 and moves are fine. Other payload field names (`payload` of a transport chunk) are not matched: a JWT `payload` shares the name.
- `slice-image-closure` counts only the last (runtime) stage of the Dockerfile, with `COPY --from` transfers followed through the stage they read from. A relative import is looked up from where its importer is installed in the image, so a module installed elsewhere does not count.
- `tracked-state` checks file kinds and sizes, not contents: a secret in a tracked source file is not found (test canaries make a token-prefix scan too noisy today).
- `retired-names` counts lines per file; a retired name in a file name counts once more.
- `perf-budget-tighten-only` compares the ceilings in `perf-budgets/*.json` and `apps/kernel/agent_context_budget.json` with the merge base and reads `budget raised:` lines from the commit messages since it. It cannot tell whether review approved the line; the reviewer line in `AGENTS.md` does. It does not measure anything: each budget's gate does (`docs/PERFORMANCE_BUDGETS.md`).
- `project-id-required` reads production code under `apps/kernel/src`, `apps/kernel/base/src`, `apps/kernel/device/src` and `apps/kernel/state/src` (comments, literals and test items hidden). `Option<ProjectId>`, `project_id: String::new()` and `assign_project_id` are red anywhere; an optional, `serde(default)` or `skip_serializing_if` `project_id` is red only in `session/` and `local/api/types/session*`, so list filters that take an optional project elsewhere pass. Review after 2026-12-15.
- `commit-message-rules` reads the commits between the merge base and HEAD (merge commits skipped) for attribution lines only: `Co-Authored-By:`, a "generated with <tool>" line, a robot "generated" footer and an `anthropic.com` or `openai.com` noreply address. A model or provider name in a subject is not matched, since commits about the Claude provider are normal. On a shallow checkout, or a base with no common history, it fails and names the fetch (CI checks out with `fetch-depth: 0`) instead of passing on an empty range. The squash message GitHub writes is not a commit on the branch and is not seen.
- `no-dead-code-allow` reads `dead_code` and `unused*` allowances (also inside `cfg_attr`) in production Rust under `apps/`, `packages/` and `adapters/`; test code, comments and strings are hidden first. A clippy allowance is not matched.
- `no-legacy-read-paths` finds every serde alias (each `alias =` in an attribute counts) and Rust or top-level TypeScript declarations whose name starts with `legacy` or `Legacy` (`legacy_` in Rust). A legacy path under another name is not seen. Each list entry says what the alias or declaration still reads.
- `no-empty-catch` finds `catch {}` with nothing in the braces in non-test `.ts` and `.tsx` under `apps/` and `packages/`; a catch holding only a comment passes, and `.mjs` scripts and `.catch(() => {})` are not scanned. TypeScript comments and the text of string and template literals are skipped (`scripts/lib/ts-code.mjs`); a `String.raw` template is a program for another runtime and is scanned.
- `no-full-snapshot-on-read-path` reads only the read-path files its table names (`READ_PATHS`) and matches calls of methods named `*session*_snapshot(s)*`; a full snapshot built by a helper in another file is not seen. A listed file that disappears is red until the table is updated.
- `no-spawn-in-periodic-loop` treats a `loop`/`while` body as periodic when it calls `sleep`, `sleep_until`, `recv_timeout`, `interval` or `.tick()`, and a spawn as `process_spawn::command(` or `Command::new(`, also through functions of the same file. A child started through a closure parameter or a function of another file is not seen, and `cfg` branches are not told apart (a macOS-only `ps` counts on every platform).
- `no-polling-where-subscription` reads production `.ts`/`.tsx` under `apps/*/src` and `packages/*/src` for `setInterval` callbacks and loops that `await` a `delay`, `sleep` or `setTimeout`, also through functions of the same file. The Cloud web client is in chariox-cloud and is not scanned here.
- `no-provider-name-list` scans production source under `apps/kernel/src`, `apps/kernel/base/src`, `apps/kernel/device/src`, `apps/kernel/state/src`, `apps/cli/src`, `packages/kernel-client/src`, `apps/setup`, `apps/server/src` and `scripts` (excluding each provider's own adapter files, `apps/kernel/base/src/provider/descriptors.rs`, `apps/kernel/base/src/provider/registry.rs`, `scripts/checks/`, tests, fixtures and docs; comments and `#[cfg(test)]`/`#[cfg(any(test, feature = "test-support"))]`/`#[test]` items are stripped). It flags lists or clusters (within 6 lines) of three or more provider ids (`claude`, `codex`, `opencode`, `antigravity`, with launch variants folded to their family) as string literals, and two-name gates (`matches!`, `.includes`/`.contains`, `new Set`, `|` union/pattern, or `==`/`!=` boolean gates). Unquoted object keys and single-provider checks are not matched.
- `no-test-support-in-release` scans every `Cargo.toml` and release build script/workflow/Dockerfile so the `"test-support"` feature is never enabled in `[features]` `default` (or any non-test feature), never enabled in normal/build/target/workspace dependencies, and never passed (directly or via `--all-features`) on a `--release` Cargo build command.
- `no-test-support-behavior-flip` scans Rust source under split kernel library crates (`apps/kernel/*/src/**/*.rs`, including `base`, `device` and `state`) for `not(any(test, feature = "test-support"))` and `cfg!(any(test, feature = "test-support"))` (excluding `//` comment lines), with inert hooks and already-runtime-gated sites recorded in its shrink-only allow list.

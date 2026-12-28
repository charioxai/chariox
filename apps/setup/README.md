<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Chariox Setup (MP-07 / MP-08 / MP-11)

An owner's agent (or the owner, with `/machine add`) gets a one-line command from
the kernel's `IssueOwnMachineEnrollment` request; running it in the new machine's
own shell downloads this Setup and redeems its single-use code with `--enroll`.
Chariox does not log in to the machine or install over SSH.

One generic executable contains public release selection and verification inputs,
never a user enrollment code or credential. Linux x86_64, Linux arm64 and macOS arm64 share
PR1's marked per-user installer, signed immutable release trees, isolated service
and state roots. Linux uses systemd --user; macOS uses launchd in the user's GUI
domain. Setup requires Python 3 for the existing bounded archive extractor.
Before it creates, downloads or enables anything, Linux Setup checks that the user has a systemd
user manager. A user without one (for example an exec/su user on a host without lingering) gets one
plain message saying so, with both fixes (log in through a session that has a user manager, or ask
the host administrator to run `loginctl enable-linger <user>`), and Setup exits non-zero having
changed nothing.
Next, still before any download and before an enrollment code is used, Linux Setup looks at
everything only an administrator can provide: Bubblewrap (agents run inside it), permission for
Bubblewrap to make its sandbox where the system blocks that (Ubuntu 24.04 and later), and
lingering, so the user service survives logout. If something is missing, Setup says why in one
sentence and does all of it behind one `sudo`, which asks for the password itself on the terminal,
also when Setup came through a pipe. As root it does the same without `sudo`; if nothing is missing
it uses no `sudo`. While the system installs its own updates, Setup waits up to 10 minutes. Without
sudo rights, or without a terminal where sudo needs one, it stops and prints the exact commands for
an administrator. The permission is one AppArmor profile, `/etc/apparmor.d/chariox-bwrap`, for the
one `bwrap` program and only for user namespaces; it stays over a restart. Setup leaves a profile
that already covers that program as it is, and never switches a protection of the system off.
`--uninstall` takes its own profile out again after the last Chariox install of any user.
The same step brings what the machine's Browser needs on Ubuntu 24.04, Debian 12 and later (x86_64);
older ones lack a part that the kernel's keyboard helper imports. It is the pinned Chrome, owned by root, its system packages (`Xvfb`, `openbox`, Python parts, libraries), and an AppArmor
permission for exactly that Chrome and its launcher. Setup carries the files of the root installer for
that (`deploy/local-linux/install-root.sh install-browser`) and has no list of its own. About 310 MB are
loaded on a new system; Setup says so before and shows how far it is. The Browser never stops the
installation of Chariox: without rights, network or a supported system Setup says in one sentence what
is missing and how to try again (`chariox-setup --browser`, by any administrator, once for the whole
system). Linux arm64 gets no Browser yet: the lockfile pins only the x86_64 Chrome. The last uninstall
takes Chrome and its permission out again if Setup brought them; the system packages stay.
When the machine is ready, Setup says so with the machine's name and the address of the web app of
the Cloud it signed in to, and opens that page if the person has a screen (not over SSH). One more
line tells an agent how to start. What Setup prints carries no internal codes; no program reads it,
the exit status is the result.
A fresh Linux x86_64 installation provisions Claude Code, Codex CLI (including its
code-mode host, rg and bwrap), and OpenCode before starting the kernel; Linux arm64
and macOS arm64 provision OpenCode the same way. Setup uses an explicit provider
executable selection first, then the first match in the invoking user's PATH, then
standard user and system locations. It prints the selected path and version and
records the path in the kernel's user service. An existing executable stays where it
is. When an existing OpenCode is older than version 2 (which the kernel refuses),
Setup skips it and installs Chariox's own pinned OpenCode 2 beside it under
`~/.local/share/chariox/providers/opencode`, leaving the person's installation
untouched; `--upgrade` and kernel self-update do the same when upgrading an install
that used OpenCode 1. For other providers whose version is older than Chariox's
tested version, Setup shows how to update that installation through the provider.
Missing CLIs are installed under `~/.local/share/chariox/providers` from the
official platform packages pinned in the toolchain lockfile. Setup does not sign in
to providers or change their configuration or account files.
The Codex package's bwrap is for Codex. The kernel still needs the host's
Bubblewrap and namespace support for its own agent confinement.

Apps and the browser controller run on Node.js 22 or newer, which many distributions do not ship. If the
kernel would accept a Node.js that is already in the PATH of the person or in a system folder, the
service uses that and Setup downloads nothing. Otherwise, on amd64 and arm64, Setup brings the
official build pinned with its checksum in `node-linux.lock.json`, only for Chariox: the program and
its licence go to `~/.local/share/chariox/node`, and only the PATH of the kernel's service names that
folder, as its last entry. The person's PATH, shell files, `~/.local/bin` and any other Node.js stay
as they are, and one installed later in a folder of that PATH goes first. Agents and other programs
the service starts see that PATH too. `--repair`, `--upgrade` and a second run bring a missing or
older file of an install back; `--uninstall` deletes it with the last Chariox install of the user. An
install made without this keeps its service as it is; `--uninstall` and a new Setup give it Node.js.
Setup for macOS brings no Node.js: there, Apps need one that the person installed.

The Linux executable carries its JavaScript runtime (no Node/Bun install); its
libc floor is the build target's. CI also packages unsigned amd64 and arm64 `.deb`
packages for Linux (libc 2.35+); each contains only the generic executable and metadata,
with no install scripts or service activation. Kernel setup still runs as the
intended user. The executable/install script is the default per-user path without
sudo. macOS .app packaging is an unsigned skeleton
opening the terminal flow; real signing/notarization and launchd are owner gates.

## MP-07 / MP-08 installation and lifecycle

Run `chariox-setup` to download/verify the selected CLI/kernel release, create a
user service, open **Approve this machine**, persist that kernel's key-bound
credential, start it and wait for authenticated local relay readiness.
`--install-only --login` installs the CLI/service definition first, then runs
`chariox login`. Login enrolls the terminal separately; with no local kernel it
offers **Set up a Chariox kernel on this machine?**. Accepting invokes Setup and
the ordinary kernel device flow. The detached TUI offers `/cloud setup` after
login. A later `chariox setup` accepts the same offer. No terminal credential or
provider account is passed to Setup.

`--repair` verifies cached release bytes and restores a missing marked service
file, then enrolls/starts if needed. Edited/foreign files are refused.
`--upgrade --release-version VERSION` verifies the new signed release under the
original public pin, captures current readiness, stops only this service,
atomically switches its release pointer and requires readiness with the same
identity. Failure restores the old pointer/marker/service. A pending upgrade
journal rolls back before the next operation. The exclusive install-directory
lock names its owner (process number, start time and boot); when that process no
longer runs, the next Setup takes the lock over by itself, and one that really
runs is never disturbed. An unmarked lock, as the kernel's own update makes it,
is refused and is free after an hour. Ctrl-C or a lost connection during the
approval ends Setup in order. Power-loss/filesystem durability and real reboot recovery
are not established by source tests. `--uninstall` stops/disables only this
service and removes its marked release root and CLI links; private kernel state
and Cloud directory ownership are retained. Unlink/identity retirement remains
an explicit ordinary kernel action, not implicit filesystem deletion.

Default install ID `local` uses `~/.local/share/chariox/machines/local`,
`~/.chariox/dev/machines/local`, Linux `chariox-machine-local.service` or macOS
`com.chariox.kernel.local.plist`, loopback ports 55139/55140, and `~/.local/bin`
CLI links. Other `--id ID --port PORT` installs get independent roots/services
and `chariox-ID` / `chariox-setup-ID` links. Existing installations and
`chariox-md-staging.service` / `~/.chariox/dev/md-staging` are never adopted.
The install ID, kernel/MCP ports and release are explicit public selections.
Login offers inspect ordinary fresh heartbeat records in these isolated roots
as well as the default registry; stopped/stale kernels remain eligible for repair.

## MP-07 / MP-11 public bootstrap and owner signing

`deploy/setup/install.sh` is a template. Build a versioned script/executable:

```sh
node scripts/build-chariox-setup.mjs --version VERSION --public-key PUBLIC_HEX \
  --target linux-x64 --output /absolute/task-owned/output
```

The connected service Setup enrolls with comes from the build: `--control-plane-url URL`, or by
default `DEFAULT_CONTROL_PLANE_URL` in `packages/kernel-client/src/default-control-plane.ts`, the one
place the repository names a default host. `--api-url` at run time overrides it.

MP-07 / MP-11: the shell bootstrap requires curl, Python 3 and an OpenSSL build
with Ed25519 `pkeyutl -rawin` verification on `PATH`. It verifies a public RFC 8032
test vector before downloading Setup; compatible OpenSSL versions pass, while
macOS's system LibreSSL is refused with a prerequisite diagnostic.
On macOS, install and select a compatible verifier before running the script:

```sh
brew install openssl@3
export PATH="$(brew --prefix openssl@3)/bin:$PATH"
```

The public key must come from the approved release inventory; there is no TOFU
or pin downloaded beside an artifact. Publish rendered `install.sh` and a Setup
executable named `chariox-setup-VERSION-PLATFORM` with a detached `.sig` (128
lowercase hex characters). Bundle artifacts use the existing
`chariox-VERSION-PLATFORM.tar.gz`, `.manifest.json` and `.manifest.sig` layout.
Public asset redirects are bounded and HTTPS only; ticket redemption never
follows redirects. Setup verifies the bundle and nested runtime inventory before
executing any downloaded binary. The existing Path-1 verifier/bootstrap and root
App-runtime installer remain unchanged. Per-user setup doesn't enroll privileged
App helpers or configure Docker/system services.

### Publish Linux Setup

A Linux release provides Setup for `linux-x64` and `linux-arm64`. Prepare each platform's
`bin/` tree from the release commit with the standalone `chariox`, `chariox-kernel`,
`chariox-relay`, `chariox-app-package`, and `chariox-app-wasm-worker` executables (an arm64
tree comes from an arm64 build). Use the Linux build instructions in
[`release-bundle.yml`](../../.github/workflows/release-bundle.yml), including the
Ubuntu 22.04 build for the supported glibc baseline.

Every machine downloads the slice image of its release at the first Start of a slice, so each
release has one archive per Docker architecture: `amd64` for `linux-x64`, `arm64` for
`linux-arm64` and `darwin-arm64`. Build it on a Linux machine of that architecture, with
Docker, from the slice sources of the release commit:

```sh
node scripts/release-bundle.mjs slice-context --source-commit "$(git rev-parse HEAD)" --output "$SLICE_CONTEXT"
"$SLICE_CONTEXT/apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh" build-source-image
node scripts/slice-image-archive.mjs export --image chariox-slice-linux:0.1.0 --output "$SLICE_IMAGES/amd64"
```

`prepare` writes the archive's URL, size and SHA-256 into the signed bundle and refuses an
image built from other sources; `assemble` puts the archive into the release directory.

From the release checkout, prepare each platform's unsigned bundle with a version, the
approved release public pin, the HTTPS release and control-plane origins, and the release's
platforms. `--platforms` names every Linux platform of the release: the installer sends a
machine only to those, and every run renders the same `install.sh`. This command uses Bun
to compile Setup and emits the small signing documents separately.

```sh
node scripts/build-agent-trigger-gateway.mjs --output "$AGENT_TRIGGER_GATEWAY"
for PLATFORM in linux-x64 linux-arm64; do
  case "$PLATFORM" in linux-x64) ARCHITECTURE=amd64 ;; *) ARCHITECTURE=arm64 ;; esac
  node scripts/prepare-linux-setup.mjs prepare --platforms linux-x64,linux-arm64 --platform "$PLATFORM" \
    --version "$VERSION" --public-key "$RELEASE_PUBLIC_HEX" --executables "$UNSIGNED_DIRECTORY/$PLATFORM" \
    --release-base "$RELEASE_BASE" --control-plane-url "$CONTROL_PLANE_URL" \
    --agent-trigger-gateway "$AGENT_TRIGGER_GATEWAY" \
    --builtin-apps-dir "$BUILTIN_APPS" --slice-image "$SLICE_IMAGES/$ARCHITECTURE" --output "$OUTPUT/$PLATFORM"
done
```

Transfer only each platform's `signing/` documents and `scripts/sign-linux-setup-documents.mjs`
to the signing machine. Verify the independently recorded request checksums.

```sh
node sign-linux-setup-documents.mjs "$PLATFORM/signing" "$REQUEST_SHA256" "$RELEASE_PEM" "signed-$PLATFORM"
```

Return the three signatures per platform to the release builder. The Linux bootstrap
verifies its detached signature over the domain-separated SHA-256 of Setup. The bundle
manifest signature covers the original manifest bytes. Assemble every platform into one
release directory, then finish it: `finish` refuses a release whose installer routes to a
platform it does not contain, and writes `SHA256SUMS`. Hand only a finished directory to the
authorized publication process.

```sh
for PLATFORM in linux-x64 linux-arm64; do
  case "$PLATFORM" in linux-x64) ARCHITECTURE=amd64 ;; *) ARCHITECTURE=arm64 ;; esac
  node scripts/prepare-linux-setup.mjs assemble --platform "$PLATFORM" --version "$VERSION" \
    --public-key "$RELEASE_PUBLIC_HEX" --output "$OUTPUT/$PLATFORM" --signed "signed-$PLATFORM" \
    --slice-image "$SLICE_IMAGES/$ARCHITECTURE" --assets "$RELEASE_DIRECTORY"
done
node scripts/prepare-linux-setup.mjs finish --version "$VERSION" --public-key "$RELEASE_PUBLIC_HEX" --assets "$RELEASE_DIRECTORY"
```

Use a separate staging prerelease version and staging origin for rental
validation. Use a staging artifact host for the drill. Public versions and
production origins are signed from their final release checkout, and public
publication is a separate operator step. The Linux installer starts the
device-code approval flow when run with no arguments.

The Add this machine command passes `--enroll` and supplies a browser-issued code
on stdin. Both forms install and start the kernel. Use `--install-only --login`
explicitly for the separate terminal login flow.

### Publish macOS Setup

macOS publication is blocked on Miguel's Developer ID Application certificate
and Apple notary credentials. The Linux command above can publish while those
are pending. Once available, codesign/notarize/staple the macOS executable before
computing its detached release signature:

```sh
node scripts/sign-chariox-setup.mjs --artifact /path/to/final/executable \
  --signature /path/to/executable.sig --public-key PUBLIC_HEX \
  --signer /absolute/owner-signing-hook
```

The owner hook signs the final bytes and writes their Ed25519 signature as
lowercase hex. The helper verifies it against the approved public pin.

## MP-08 / MP-11 single-use browser codes

`--enroll` accepts **no argument value**. Supply the code only through stdin or
the hidden one-time terminal prompt:

```sh
curl -fsSL https://chariox.com/install.sh -o /tmp/chariox-install.sh
sh /tmp/chariox-install.sh --enroll
rm /tmp/chariox-install.sh
```

With `curl | sh --enroll`, Setup prompts via `/dev/tty` when script stdin is
exhausted. No code is included in argv, environment, a file, notices or logs.
The kernel uses the existing ticket variant of `/auth/device/poll` to obtain only
its own credential. Buffers are cleared and ticket references dropped after
redemption. A browser code without an expected-owner hint is refused for an
already-enrolled root rather than silently claiming another user's enrollment;
use ordinary device-flow repair for that root. Copy-kernel/context UX is PR4, using the
existing encrypted context transfer; provider logins remain per machine.

## MP-07 / MP-08 / MP-10 / MP-11 evidence limits

Focused fixtures prove signature/digest refusal, nested inventory verification,
exact service/path isolation, repeat behavior, repair, upgrade rollback,
interrupted-journal recovery, stdin-only codes and local kernel enrollment seams.
Real Cloud/device approval, signed published artifacts, macOS signing/launchd,
real systemd, Mac-to-LAN and fresh-machine parity remain coordinator acceptance.
No MP item is closed by the local mocked drills.

## Linux build machines

For native builds on a Linux x86-64 machine, run these commands as the user
who will build, in the build workspace on that machine:

```sh
chariox-setup build-toolchain prepare
chariox-setup build-toolchain run -- cargo build -p chariox-kernel --locked
```

Setup checks whether the existing C and C++ compilers can link, and whether
pkg-config can find OpenSSL and D-Bus and the host has CMake, make, Perl and
libclang. It uses those tools when present. Otherwise, prepare needs curl,
Python 3 (the same one Setup already requires; no tar or bzip2 is needed on the
host), and HTTPS access to conda-forge. Setup verifies the micromamba
archive and uses the [pinned package list](build-toolchain-linux-x64.lock).
The managed environment lives in `~/.local/share/chariox/build-toolchain`.
The run action sets compiler, linker, library and Clang header paths for that
command.
Use the project's own Rust toolchain and flags for optional build features.

`chariox-setup build-toolchain status` reports system, managed version, or
missing. An agent reading a ready allocation's machine status also gets the
target's managed toolchain version, `not_installed`, or `unavailable` if the
target could not answer. `chariox-setup build-toolchain remove` removes the
managed environment in one step. Existing system tools are still eligible on
the next run.

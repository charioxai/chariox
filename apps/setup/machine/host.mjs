// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: what Setup needs from the administrator of a Linux system, done in one step.
import { spawn } from "node:child_process"
import { closeSync, openSync } from "node:fs"
import { lstat, mkdir, mkdtemp, readFile, readdir, realpath, rm, writeFile } from "node:fs/promises"
import { tmpdir, userInfo } from "node:os"
import { dirname, join } from "node:path"

import { command } from "./remote.mjs"

const PROFILES = "/etc/apparmor.d", PROFILE = "chariox-bwrap"
const RESTRICTION = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns"
// The Browser's and Slices' files are the ones of the root installer; Setup carries them and lists nothing a second time.
export const BROWSER_FILES = ["install-root.sh", "install-browser-dependencies.sh", "kernel-browser-chromium.lock.json", "chariox-app-bwrap.apparmor"]
export const SLICE_FILES = ["install-root.sh", "provision-docker-admission-locks.py", "chariox-docker-admission-locks.service"]
export const MACOS_SLICE_FILES = ["local-macos/install-docker-admission-locks.py", "local-linux/provision-docker-admission-locks.py", "local-macos/dev.chariox.docker-admission-locks.plist"]
const SETUP_BROWSER = "/var/lib/chariox-local-install/setup-browser"
const UNUSED = "No enrollment code was consumed."
const fail = message => { throw new Error(message) }

/** Lets one program make user namespaces and changes nothing else on the system. */
export function bubblewrapProfile(path) {
  return `# Written by Chariox Setup; removed with the last Chariox install.
# Chariox runs agents inside Bubblewrap. This lets only this program make user namespaces.
abi <abi/4.0>,
include <tunables/global>
profile ${PROFILE} ${path} flags=(unconfined) {
  userns,
}
`
}
// A line that opens a profile for this path, for JavaScript (\\s) and for grep -E ([[:space:]]).
export const attachment = (path, space) => `^${space}*(profile${space}+([^{]+${space}+)?)?"?${path.replaceAll(".", "[.]")}"?${space}*(flags|xattrs|[(]|[{])`

// Every step an administrator must take, as one program behind one sudo, so sudo asks at most once.
// "-" leaves a step out. Its exit codes start at 40: sudo itself ends with 1 when it refuses.
// Slices (47) and Browser (46, or 48 if both failed) come last: everything before them is done then, and Setup goes on.
export const PREPARE = `
umask 022
PATH="$PATH:/usr/sbin:/usr/bin:/sbin:/bin" LC_ALL=C DEBIAN_FRONTEND=noninteractive
export PATH LC_ALL DEBIAN_FRONTEND
unset CHARIOX_LOCAL_INSTALL_ROOT CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
manager=$1 bwrap=$2 linger=$3 profiles=$4 text=$5 attached=$6 limit=$7
say() { printf '%s\\n' "$*" >&2; }
log=$(mktemp) || exit 45
trap 'rm -f "$log"' EXIT
waited=0
# What a failed step said, without the lines the root installer writes for its own log, unless there is nothing else.
plain() { grep -v "^[[]chariox-install]" "$log" || sed "s/^[[]chariox-install] //; s/^error: //" "$log"; }
run() {
  while ! "$@" >"$log" 2>&1; do
    if ! grep -Eq 'Could not get lock|Unable to (lock|acquire)' "$log"; then plain | tail -n 5 >&2; return 1; fi
    [ "$waited" -lt "$limit" ] || return 40
    [ "$waited" -gt 0 ] || say "This system is busy with its own updates. Setup waits for them, at most $((limit / 60)) minutes."
    sleep 5
    waited=$((waited + 5))
  done
}
case $manager in
  apt-get)
    # One unreachable package source must not stop the others.
    run apt-get update
    [ $? -ne 40 ] || exit 40
    run apt-get install -y --no-install-recommends bubblewrap ;;
  dnf) run dnf install -y bubblewrap ;;
esac
result=$?
[ "$result" -ne 40 ] || exit 40
[ "$result" -eq 0 ] || exit 41
if [ "$bwrap" != - ]; then
  file=$profiles/${PROFILE} present=
  for other in "$profiles"/*; do
    [ "$other" = "$file" ] || ! grep -Eqs "$attached" "$other" || present=yes
  done
  if [ -z "$present" ]; then
    printf '%s' "$text" >"$file" && chmod 644 "$file" || exit 43
    apparmor_parser -r "$file" >&2 || { rm -f "$file"; exit 43; }
  fi
fi
[ "$linger" = - ] || loginctl enable-linger "$linger" >&2 || exit 44
slice_failed=0 browser_failed=0
kit= slice_kit=
trap 'rm -rf "$log" "$kit" "$slice_kit"' EXIT
if [ "\${12:--}" != - ]; then
  slice_kit=$(mktemp -d) || slice_failed=1
  if [ "$slice_failed" -eq 0 ]; then
    printf '%s' "\${12}" >"$slice_kit/${SLICE_FILES[0]}" && printf '%s' "\${13}" >"$slice_kit/${SLICE_FILES[1]}" &&
      printf '%s' "\${14}" >"$slice_kit/${SLICE_FILES[2]}" || slice_failed=1
  fi
  if [ "$slice_failed" -eq 0 ]; then
    run bash "$slice_kit/${SLICE_FILES[0]}" install-slices || slice_failed=1
  fi
fi
if [ "\${8:--}" != - ]; then
  kit=$(mktemp -d) || browser_failed=1
  if [ "$browser_failed" -eq 0 ]; then
    printf '%s' "$8" >"$kit/${BROWSER_FILES[0]}" && printf '%s' "$9" >"$kit/${BROWSER_FILES[1]}" &&
      printf '%s' "\${10}" >"$kit/${BROWSER_FILES[2]}" && printf '%s' "\${11}" >"$kit/${BROWSER_FILES[3]}" || browser_failed=1
  fi
  if [ "$browser_failed" -eq 0 ]; then
    say "System packages for the Browser (about 110 MB on a new system)"
    run bash "$kit/${BROWSER_FILES[1]}" || browser_failed=1
  fi
  if [ "$browser_failed" -eq 0 ]; then
    exec 3>&2
    CHARIOX_INSTALL_PROGRESS=3 run bash "$kit/${BROWSER_FILES[0]}" install-browser || browser_failed=1
  fi
  [ "$browser_failed" -eq 0 ] && say "The Browser has what it needs."
fi
[ "$browser_failed" -eq 0 ] && [ "$slice_failed" -eq 0 ] && exit 0
[ "$browser_failed" -ne 0 ] && [ "$slice_failed" -ne 0 ] && exit 48
[ "$browser_failed" -ne 0 ] && exit 46
exit 47
`
// The profile and the Browser go with the last Chariox install of any user, and only while they are what Setup wrote.
export const WITHDRAW = `
PATH="$PATH:/usr/sbin:/usr/bin:/sbin:/bin"
unset CHARIOX_LOCAL_INSTALL_ROOT CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
file=$1 text=$2
used=$(getent passwd | cut -d: -f6 | sort -u | while read -r home; do
  for marker in "$home"/.local/share/chariox/machines/*/install.json; do [ ! -e "$marker" ] || echo yes; done
done)
[ -z "$used" ] || exit 0
result=0
if [ "$file" != - ] && [ "$(cat "$file")" = "$text" ]; then
  apparmor_parser -R "$file" >&2
  rm -f "$file" || result=1
fi
if [ "\${3:--}" != - ]; then
  kit=$(mktemp) && printf '%s' "$3" >"$kit" && said=$(bash "$kit" uninstall-browser 2>&1) || { printf '%s\\n' "$said" >&2; result=1; }
  rm -f "$kit"
fi
exit $result
`
// macOS Slices host preparation: installs the host-wide Docker admission locks and LaunchDaemon in one step.
export const PREPARE_MACOS_SLICES = `
umask 022
PATH="$PATH:/usr/sbin:/usr/bin:/sbin:/bin" LC_ALL=C
export PATH LC_ALL
unset CHARIOX_LOCAL_INSTALL_ROOT CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
kit=$(mktemp -d) || exit 47
trap 'rm -rf "$kit"' EXIT
mkdir -p "$kit/local-linux" "$kit/local-macos" || exit 47
printf '%s' "$1" >"$kit/${MACOS_SLICE_FILES[0]}" &&
  printf '%s' "$2" >"$kit/${MACOS_SLICE_FILES[1]}" &&
  printf '%s' "$3" >"$kit/${MACOS_SLICE_FILES[2]}" || exit 47
python3 "$kit/${MACOS_SLICE_FILES[0]}" || exit 47
`
function terminal() {
  // sudo reads the password from the terminal itself, also when Setup came through a pipe (curl | sh).
  try { closeSync(openSync("/dev/tty", "r+")); return true } catch { return false }
}
async function administrator(host, script, args) {
  const shell = ["/bin/sh", "-c", script, "chariox-setup", ...args]
  const argv = host.uid === 0 ? shell : ["sudo", ...(host.terminal() ? [] : ["-n"]), "--", ...shell]
  return host.elevate(argv)
}
function elevate([program, ...args]) {
  return new Promise(done => {
    const child = spawn(program, args, { stdio: ["ignore", "ignore", "inherit"] })
    child.once("error", () => done(1))
    child.once("close", code => done(code ?? 1))
  })
}
const system = () => ({
  invoke: command, uid: process.getuid(), user: userInfo().username, path: process.env.PATH, profiles: PROFILES,
  browserMark: SETUP_BROWSER, browserReady, slicesReady, macosSlicesReady, terminal, elevate, notice: message => process.stderr.write(`${message}\n`),
  restricted: () => readFile(RESTRICTION, "utf8").then(value => value.trim() === "1", () => false),
})
// Strip test-only installer root overrides so user environment variables cannot redirect or spoof host checks.
function cleanInstallEnv() {
  const env = { ...process.env }
  delete env.CHARIOX_LOCAL_INSTALL_ROOT
  delete env.CHARIOX_LOCAL_INSTALL_BROWSER_LOCK
  return env
}
// A system without sudo has an administrator who works as root.
const sudoPrefix = async host => await onPath("sudo", host.path) ? "sudo " : ""
/** The root installer's own look: is everything there that the Browser needs? It changes nothing. */
export async function browserReady(files) {
  const kit = await mkdtemp(join(tmpdir(), "chariox-browser-"))
  try {
    for (const name of BROWSER_FILES) await writeFile(join(kit, name), files[name], { mode: 0o600 })
    await command("bash", [join(kit, BROWSER_FILES[0]), "install-browser", "--check"], false, undefined, cleanInstallEnv())
    return true
  } catch { return false } finally { await rm(kit, { recursive: true, force: true }) }
}
/** The root installer's own look: are the host-wide Docker admission locks and boot unit in place? Changes nothing. */
export async function slicesReady(files) {
  const kit = await mkdtemp(join(tmpdir(), "chariox-slices-"))
  try {
    for (const name of SLICE_FILES) await writeFile(join(kit, name), files[name], { mode: 0o600 })
    await command("bash", [join(kit, SLICE_FILES[0]), "install-slices", "--check"], false, undefined, cleanInstallEnv())
    return true
  } catch { return false } finally { await rm(kit, { recursive: true, force: true }) }
}
/** macOS root installer's own look: are the host-wide Docker admission locks and LaunchDaemon in place? Changes nothing. */
export async function macosSlicesReady(files) {
  const kit = await mkdtemp(join(tmpdir(), "chariox-macos-slices-"))
  try {
    await mkdir(join(kit, "local-linux"), { recursive: true })
    await mkdir(join(kit, "local-macos"), { recursive: true })
    for (const name of MACOS_SLICE_FILES) await writeFile(join(kit, name), files[name], { mode: 0o600 })
    await command("python3", [join(kit, MACOS_SLICE_FILES[0]), "--check"], false, undefined, cleanInstallEnv())
    return true
  } catch { return false } finally { await rm(kit, { recursive: true, force: true }) }
}
/** Whether Setup should prepare Docker admission locks for Slices during host preparation. */
async function slicesNeed(host, alreadyElevating) {
  const { slices } = host
  if (!slices?.files || slices.done) return false
  if (await host.slicesReady(slices.files)) return false
  if (!alreadyElevating && !await onPath("docker", host.path)) return false
  return true
}
/** What stands between this system and a working Browser: null when nothing does, else "apt" when Setup can bring it. */
async function browserNeed(host) {
  const { browser, notice } = host
  // Setup looks twice in one run; the Browser gets one try and one message.
  if (!browser?.files || browser.done) return null
  if (await host.browserReady(browser.files)) return null
  if (browser.platform === "linux-x64" && await onPath("apt-get", host.path)) return "apt"
  browser.done = true
  notice(browser.platform === "linux-x64"
    ? "Setup can bring what the Browser needs only on Ubuntu and Debian, so the Browser will not start on this system. Everything else works."
    : "This version of Chariox brings no Browser for ARM computers. Everything else works.")
  return null
}
const LATER = "Everything else works. When it can be done, run ~/.local/bin/chariox-setup --browser. An administrator can also do it from their own account: the same Setup command with --browser, once for the whole system."
async function onPath(name, path = "") {
  for (const directory of path.split(":").filter(entry => entry.startsWith("/"))) {
    const found = await realpath(join(directory, name)).catch(() => null)
    if (found) return found
  }
  return null
}
// AppArmor knows a program by its path, so the permission is only for a path that nobody but root can change.
async function administered(path) {
  for (let part = path; ; part = dirname(part)) {
    const m = await lstat(part)
    if (m.uid !== 0 || (m.mode & 0o022)) return false
    if (part === "/") return true
  }
}
/** The profile file of someone else that already covers this path, if there is one. */
async function foreignProfile(profiles, path) {
  const opens = new RegExp(attachment(path, "\\s"), "m")
  for (const entry of await readdir(profiles, { withFileTypes: true }).catch(() => [])) {
    const file = join(profiles, entry.name)
    const text = entry.isDirectory() ? "" : await readFile(file, "utf8").catch(() => "")
    if (opens.test(text) && !(entry.name === PROFILE && text === bubblewrapProfile(path))) return file
  }
  return null
}
const list = parts => parts.length < 2 ? parts.join("") : `${parts.slice(0, -1).join(", ")} and ${parts.at(-1)}`
function commandsFor({ manager, bwrap, linger, profiles }, sudo) {
  const file = join(profiles, PROFILE)
  return [
    ...(manager ? ["# Install Bubblewrap", manager === "dnf" ? `${sudo}dnf install -y bubblewrap` : `${sudo}apt-get update; ${sudo}apt-get install -y --no-install-recommends bubblewrap`] : []),
    ...(bwrap ? ["# Allow Bubblewrap, and only it, to make its sandbox, also after a restart", `${sudo}tee ${file} >/dev/null <<'EOF'\n${bubblewrapProfile(bwrap)}EOF`, `${sudo}apparmor_parser -r ${file}`] : []),
    ...(linger ? ["# Keep Chariox running after logout", `${sudo}loginctl enable-linger ${linger}`] : []),
  ].join("\n")
}
/**
 * Agents run inside Bubblewrap, and the kernel is a user service that must survive logout. Setup looks at
 * everything this needs first. What only an administrator can do it does in one step: directly as root,
 * otherwise behind one sudo, which asks for the password itself. It never switches a protection off.
 */
export async function prepareHost(overrides = {}) {
  const host = { ...system(), ...overrides }
  const { invoke, uid, user, notice, profiles } = host
  if (!Number.isSafeInteger(uid) || uid < 0) fail("cannot identify the user service owner")
  const works = (program, args) => invoke(program, args).then(() => true, () => false)
  const confines = () => works("bwrap", ["--dev-bind", "/", "/", "--", "/bin/true"])
  const lingers = () => invoke("loginctl", ["show-user", String(uid), "--property=Linger", "--value"], true).then(value => value.trim() === "yes", () => false)
  const needs = { profiles }
  // logind lets most users keep their own services running; an administrator is needed only where it refuses.
  if (!await lingers()) {
    await works("loginctl", ["--no-ask-password", "enable-linger", String(uid)])
    if (!await lingers()) needs.linger = user
  }
  if (!await confines()) {
    const found = await onPath("bwrap", host.path)
    if (!found) {
      needs.manager = await onPath("apt-get", host.path) ? "apt-get" : await onPath("dnf", host.path) ? "dnf" : null
      if (!needs.manager) fail(`Agents run inside Bubblewrap, and Setup can install it only with apt-get or dnf. Install the bubblewrap package with this system's package manager, then start Setup again. ${UNUSED}`)
    }
    const path = found ?? "/usr/bin/bwrap"
    const foreign = await foreignProfile(profiles, path)
    // Root needs no user namespace. Everyone else does, and Ubuntu gives one only to programs with a profile.
    if (uid !== 0 && !foreign && await host.restricted()) {
      if (found && !(/^[A-Za-z0-9._/-]+$/.test(found) && await administered(found))) fail(`This system lets only approved programs make a sandbox, and ${found} can be changed by users other than root, so Setup does not approve it. Remove it from PATH, then start Setup again to use the system's Bubblewrap. ${UNUSED}`)
      needs.bwrap = path
    } else if (found) {
      fail(`Bubblewrap is installed, but this system does not let it make a sandbox${foreign ? `; the AppArmor profile in ${foreign} covers it and Setup leaves that as it is` : ""}. Agents run inside that sandbox. Setup does not switch protections off: ask the administrator to allow user namespaces for ${found}, then start Setup again. ${UNUSED}`)
    }
  }
  const required = Boolean(needs.manager || needs.bwrap || needs.linger)
  const browser = await browserNeed(host)
  const slices = await slicesNeed(host, Boolean(required || browser))
  if (!required && !browser && !slices) return
  const why = [
    ...(needs.manager ? ["install Bubblewrap (it keeps agents away from Chariox's secrets)"] : []),
    ...(needs.bwrap ? ["let Bubblewrap make its sandbox on this system"] : []),
    ...(needs.linger ? ["keep Chariox running after you log out"] : []),
    ...(slices ? ["prepare Docker for Slices"] : []),
    ...(browser ? ["bring Chrome and the system packages the Browser needs (about 310 MB, a few minutes)"] : []),
  ]
  notice(`Setup needs administrator rights once, ${why.length > 1 ? "for this: " : "to "}${why.join("; ")}.${uid !== 0 && host.terminal() ? " If sudo asks for your password, only sudo reads it." : ""}`)
  const code = await administrator(host, PREPARE, [
    needs.manager ?? "-", needs.bwrap ?? "-", needs.linger ?? "-", profiles,
    needs.bwrap ? bubblewrapProfile(needs.bwrap) : "", needs.bwrap ? attachment(needs.bwrap, "[[:space:]]") : "", "600",
    ...(browser ? BROWSER_FILES.map(name => host.browser.files[name]) : slices ? ["-", "-", "-", "-"] : []),
    ...(slices ? SLICE_FILES.map(name => host.slices.files[name]) : []),
  ])
  if (browser) host.browser.done = true
  if (slices) host.slices.done = true
  if (code === 47 || code === 48 || (code !== 0 && code !== 46 && !required && slices)) {
    notice(code === 47 || code === 48
      ? "Slices could not be prepared for Docker; the lines above say why. Everything else works. Run ~/.local/bin/chariox-setup --repair when that is solved."
      : "Setup could not finish preparing Docker for Slices yet. Everything else works. Run ~/.local/bin/chariox-setup --repair when ready.")
  }
  if (code === 46 || code === 48 || (code !== 0 && code !== 47 && !required && browser)) {
    notice(code === 46 || code === 48
      ? `The Browser could not be prepared; the lines above say why. ${LATER}`
      : `Setup did not get administrator rights, so the Browser will not start on this system yet. ${LATER}`)
  }
  if (!required && (code === 46 || code === 47 || code === 48 || code !== 0)) return
  const sudo = await sudoPrefix(host)
  const commands = `\n\n${commandsFor(needs, sudo)}\n`
  if (code === 40) fail(`This system was still busy with its own updates after 10 minutes. Start Setup again when they are done. ${UNUSED}`)
  if (code === 41) fail(`The package bubblewrap could not be installed; the lines above say why. Start Setup again when that is solved. ${UNUSED}`)
  if (code !== 0 && code < 40) fail(`Setup did not get administrator rights. Ask an administrator of this system to run the lines below${sudo ? "" : " as root"}, then start Setup again. ${UNUSED}${commands}`)
  if (code !== 0 && code !== 46 && code !== 47 && code !== 48) fail(`A step that needs administrator rights did not work; the lines above say why. An administrator can run the steps by hand, then start Setup again. ${UNUSED}${commands}`)
  if (!await confines()) fail(`Bubblewrap is installed, but this system still does not let it make a sandbox, and agents run inside it. Ask the administrator to allow user namespaces for ${await onPath("bwrap", host.path) ?? "bwrap"}, then start Setup again. ${UNUSED}`)
  if (!await lingers()) fail(`Chariox would stop when you log out. Ask the administrator to run "loginctl enable-linger ${user}", then start Setup again. ${UNUSED}`)
  notice("That is done. Setup goes on.")
}
/** macOS host preparation for Slices: provisions Docker admission locks and LaunchDaemon behind one sudo when Docker is present. */
export async function prepareMacosSlices(overrides = {}) {
  const host = { ...system(), ...overrides }
  const { slices, notice, uid } = host
  if (!slices?.files || slices.done) return
  if (await host.macosSlicesReady(slices.files)) return
  const dockerSearchPath = host.dockerSearchPath ?? `${host.path ?? ""}:/usr/local/bin:/opt/homebrew/bin:/Applications/Docker.app/Contents/Resources/bin`
  if (!await onPath("docker", dockerSearchPath)) return
  notice(`Setup needs administrator rights once, to prepare Docker for Slices.${uid !== 0 && host.terminal() ? " If sudo asks for your password, only sudo reads it." : ""}`)
  const code = await administrator(host, PREPARE_MACOS_SLICES, MACOS_SLICE_FILES.map(name => slices.files[name]))
  slices.done = true
  if (code !== 0) {
    notice(code === 47
      ? "Slices could not be prepared for Docker; the lines above say why. Everything else works. Run ~/.local/bin/chariox-setup --repair when that is solved."
      : "Setup could not finish preparing Docker for Slices yet. Everything else works. Run ~/.local/bin/chariox-setup --repair when ready.")
  }
}
/** Only the Slices part, for the whole system: chariox-setup --slices. True when Slices are ready. */
export async function prepareSlices(overrides = {}) {
  const host = { ...system(), ...overrides }
  const { slices, notice } = host
  if (!slices?.files) {
    notice("This installation does not include the Slices setup files.")
    return false
  }
  const isMac = (slices.platform ?? "").startsWith("darwin")
  if (isMac) {
    if (await host.macosSlicesReady(slices.files)) return true
    const dockerSearchPath = host.dockerSearchPath ?? `${host.path ?? ""}:/usr/local/bin:/opt/homebrew/bin:/Applications/Docker.app/Contents/Resources/bin`
    if (!await onPath("docker", dockerSearchPath)) {
      notice("Docker isn’t installed on this machine.")
      return false
    }
    const code = await administrator(host, PREPARE_MACOS_SLICES, MACOS_SLICE_FILES.map(name => slices.files[name]))
    if (code === 0) return true
    notice("Slices could not be set up for Docker yet.")
    return false
  }
  if (await host.slicesReady(slices.files)) return true
  if (!await onPath("docker", host.path)) {
    notice("Docker isn’t installed on this machine.")
    return false
  }
  const code = await administrator(host, PREPARE, [
    "-", "-", "-", host.profiles, "", "", "600",
    "-", "-", "-", "-",
    ...SLICE_FILES.map(name => slices.files[name]),
  ])
  if (code === 0) return true
  notice("Slices could not be set up for Docker yet.")
  return false
}
/** Only the Browser's part, for the whole system: chariox-setup --browser. True when the Browser has what it needs. */
export async function prepareBrowser(overrides = {}) {
  const host = { ...system(), ...overrides }
  if (await host.browserReady(host.browser.files)) return true
  if (await browserNeed(host) !== "apt") return false
  host.notice(`Setup needs administrator rights once, to bring Chrome and the system packages the Browser needs (about 310 MB, a few minutes).${host.uid !== 0 && host.terminal() ? " If sudo asks for your password, only sudo reads it." : ""}`)
  const code = await administrator(host, PREPARE, ["-", "-", "-", host.profiles, "", "", "600", ...BROWSER_FILES.map(name => host.browser.files[name])])
  if (code === 0) return true
  host.notice(code === 46 || code === 40 ? "The Browser could not be prepared; the lines above say why. Start this again when that is solved." : "Setup did not get administrator rights. An administrator can do this from their own account, once for the whole system.")
  return false
}
/** After an uninstall: take back the permission Setup gave, never one that somebody else wrote or changed. */
export async function withdrawHost(home, overrides = {}) {
  const host = { ...system(), ...overrides }
  const file = join(host.profiles, PROFILE), text = await readFile(file, "utf8").catch(() => null)
  const path = text?.match(/^profile \S+ (\S+) /m)?.[1]
  const profile = Boolean(path) && text === bubblewrapProfile(path)
  const browser = host.browser?.files && await lstat(host.browserMark).then(() => true, () => false)
  if (!profile && !browser) return
  const machines = join(home, ".local/share/chariox/machines")
  for (const name of await readdir(machines).catch(() => [])) {
    if (await lstat(join(machines, name, "install.json")).catch(() => null)) return
  }
  host.notice(`Setup needs administrator rights once, to ${list([...(profile ? ["take back the permission it gave to Bubblewrap"] : []), ...(browser ? ["remove the Browser's Chrome"] : [])])}.`)
  if (await administrator(host, WITHDRAW, [profile ? file : "-", profile ? text.trimEnd() : "", ...(browser ? [host.browser.files[BROWSER_FILES[0]]] : [])]) === 0) return
  const sudo = await sudoPrefix(host)
  if (profile) host.notice(`Chariox is removed, but that permission is still there. An administrator can remove it${sudo ? "" : " as root"}:\n${sudo}apparmor_parser -R ${file}\n${sudo}rm ${file}`)
  if (!browser) return
  const allowed = join(host.profiles, "chariox-app-bwrap")
  const loaded = await lstat(allowed).then(() => `\n${sudo}apparmor_parser -R ${allowed}\n${sudo}rm ${allowed}`, () => "")
  host.notice(`Chariox is removed, but the Browser's Chrome is still there. An administrator can remove it${sudo ? "" : " as root"}:\n${sudo}rm -r /usr/lib/chariox/browser ${host.browserMark}${loaded}`)
}

// MP-07 / MP-08 / MP-11: what Setup needs from the administrator of a Linux system, done in one step.
import { spawn } from "node:child_process"
import { closeSync, openSync } from "node:fs"
import { lstat, readFile, readdir, realpath } from "node:fs/promises"
import { userInfo } from "node:os"
import { dirname, join } from "node:path"

import { command } from "./remote.mjs"

const PROFILES = "/etc/apparmor.d", PROFILE = "chariox-bwrap"
const RESTRICTION = "/proc/sys/kernel/apparmor_restrict_unprivileged_userns"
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
export const PREPARE = `
umask 022
PATH="$PATH:/usr/sbin:/usr/bin:/sbin:/bin" LC_ALL=C DEBIAN_FRONTEND=noninteractive
export PATH LC_ALL DEBIAN_FRONTEND
manager=$1 bwrap=$2 linger=$3 profiles=$4 text=$5 attached=$6 limit=$7
say() { printf '%s\\n' "$*" >&2; }
log=$(mktemp) || exit 45
trap 'rm -f "$log"' EXIT
waited=0
run() {
  while ! "$@" >"$log" 2>&1; do
    if ! grep -Eq 'Could not get lock|Unable to (lock|acquire)' "$log"; then tail -n 5 "$log" >&2; return 1; fi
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
exit 0
`
// The profile goes with the last Chariox install of any user, and only while it is what Setup wrote.
export const WITHDRAW = `
PATH="$PATH:/usr/sbin:/usr/bin:/sbin:/bin"
file=$1 text=$2
[ "$(cat "$file")" = "$text" ] || exit 0
used=$(getent passwd | cut -d: -f6 | sort -u | while read -r home; do
  for marker in "$home"/.local/share/chariox/machines/*/install.json; do [ ! -e "$marker" ] || echo yes; done
done)
[ -z "$used" ] || exit 0
apparmor_parser -R "$file" >&2
rm -f "$file"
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
  terminal, elevate, notice: message => process.stderr.write(`${message}\n`),
  restricted: () => readFile(RESTRICTION, "utf8").then(value => value.trim() === "1", () => false),
})
// A system without sudo has an administrator who works as root.
const sudoPrefix = async host => await onPath("sudo", host.path) ? "sudo " : ""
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
  if (!needs.manager && !needs.bwrap && !needs.linger) return
  const why = list([
    ...(needs.manager ? ["install Bubblewrap, which keeps agents away from Chariox's secrets"] : []),
    ...(needs.bwrap ? ["let Bubblewrap make its sandbox on this system"] : []),
    ...(needs.linger ? ["keep Chariox running after you log out"] : []),
  ])
  notice(`Setup needs administrator rights once, to ${why}.${uid !== 0 && host.terminal() ? " If sudo asks for your password, only sudo reads it." : ""}`)
  const code = await administrator(host, PREPARE, [
    needs.manager ?? "-", needs.bwrap ?? "-", needs.linger ?? "-", profiles,
    needs.bwrap ? bubblewrapProfile(needs.bwrap) : "", needs.bwrap ? attachment(needs.bwrap, "[[:space:]]") : "", "600",
  ])
  const sudo = await sudoPrefix(host)
  const commands = `\n\n${commandsFor(needs, sudo)}\n`
  if (code === 40) fail(`This system was still busy with its own updates after 10 minutes. Start Setup again when they are done. ${UNUSED}`)
  if (code === 41) fail(`The package bubblewrap could not be installed; the lines above say why. Start Setup again when that is solved. ${UNUSED}`)
  if (code !== 0 && code < 40) fail(`Setup did not get administrator rights. Ask an administrator of this system to run the lines below${sudo ? "" : " as root"}, then start Setup again. ${UNUSED}${commands}`)
  if (code !== 0) fail(`A step that needs administrator rights did not work; the lines above say why. An administrator can run the steps by hand, then start Setup again. ${UNUSED}${commands}`)
  if (!await confines()) fail(`Bubblewrap is installed, but this system still does not let it make a sandbox, and agents run inside it. Ask the administrator to allow user namespaces for ${await onPath("bwrap", host.path) ?? "bwrap"}, then start Setup again. ${UNUSED}`)
  if (!await lingers()) fail(`Chariox would stop when you log out. Ask the administrator to run "loginctl enable-linger ${user}", then start Setup again. ${UNUSED}`)
  notice("That is done. Setup goes on.")
}
/** After an uninstall: take back the permission Setup gave, never one that somebody else wrote or changed. */
export async function withdrawHost(home, overrides = {}) {
  const host = { ...system(), ...overrides }
  const file = join(host.profiles, PROFILE), text = await readFile(file, "utf8").catch(() => null)
  const path = text?.match(/^profile \S+ (\S+) /m)?.[1]
  if (!path || text !== bubblewrapProfile(path)) return
  const machines = join(home, ".local/share/chariox/machines")
  for (const name of await readdir(machines).catch(() => [])) {
    if (await lstat(join(machines, name, "install.json")).catch(() => null)) return
  }
  host.notice("Setup needs administrator rights once, to take back the permission it gave to Bubblewrap.")
  if (await administrator(host, WITHDRAW, [file, text.trimEnd()]) === 0) return
  const sudo = await sudoPrefix(host)
  host.notice(`Chariox is removed, but that permission is still there. An administrator can remove it${sudo ? "" : " as root"}:\n${sudo}apparmor_parser -R ${file}\n${sudo}rm ${file}`)
}

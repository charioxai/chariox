#!/usr/bin/env bash
# autologin.sh — the phone shell starts signed in as USER after every boot, with no greeter and no keyring prompt.
# provision-phone.sh --autologin USER runs it (phone shell profile only); it is idempotent, and a second run changes
# nothing.
#
#   autologin.sh --user NAME [--dry-run]
#
# greetd starts phosh-session for USER as its initial session (the greetd configuration is kept once, as
# <config>.pre-autologin-<date>, before the first change). An autologin gives PAM no password, so a login keyring
# encrypted with the user's password stays locked and the first app that asks for a secret puts a password dialog
# over the phone shell. The user therefore gets a login keyring without a password; an existing login keyring of any
# other kind is moved aside unopened, as login.keyring.pre-autologin-<date>, and the output says so.
# Every change prints "change: ...", every state already right "ok: ...", and --dry-run prints "would: ..." instead.
set -euo pipefail
umask 022

U=; DRY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --user) U=${2:?}; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    *) echo "usage: autologin.sh --user NAME [--dry-run]" >&2; exit 2 ;;
  esac
done

say() { printf '[autologin] %s\n' "$*"; }
die() { printf '[autologin] error: %s\n' "$*" >&2; exit 1; }
ok() { say "ok: $*"; }
act() { local what=$1; shift; if (( DRY )); then say "would: $what"; else say "change: $what"; "$@"; fi; }

[[ $(id -u) == 0 ]] || die "run as root"
[[ -n $U ]] && id "$U" >/dev/null 2>&1 || die "no user ${U:-(none given)}"
HOME_=$(getent passwd "$U" | cut -d: -f6)
[[ $HOME_ == /?* && -d $HOME_ ]] || die "user $U has no home directory"
as_user() { runuser -u "$U" -- "$@"; }
today=$(date -u +%Y%m%d)

# --- greetd: phosh-session for USER as the initial session ---------------------------------------------------------
# The greetd unit and its drop-ins as systemd reads them (also on an image that is not running).
unit=$(systemd-analyze cat-config systemd/system/greetd.service 2>/dev/null) || die "greetd is not installed: the phone shell has no session manager to sign in with"
# The configuration greetd.service starts with (--config / -c, the last ExecStart wins), else greetd's default.
exec_start=$(grep '^ExecStart=.' <<<"$unit" | tail -1)
config=$(sed -n 's/.*\(--config\|-c\)[ =]\([^ ]*\).*/\2/p' <<<"$exec_start")
config=${config:-/etc/greetd/config.toml}
[[ -f $config ]] || die "greetd's configuration $config does not exist"
want=$(printf '[initial_session]\ncommand = "phosh-session"\nuser = "%s"' "$U")
current=$(python3 - "$config" <<'PY'
import sys, tomllib
session = tomllib.load(open(sys.argv[1], "rb")).get("initial_session", {})
print(f'{session.get("command", "")}|{session.get("user", "")}')
PY
)
if [[ $current == "phosh-session|$U" ]]; then ok "greetd starts phosh-session for $U ($config)"
else
  backup=$config.pre-autologin-$today
  if [[ ! -e $backup ]]; then act "keep $config as $backup" cp -a -- "$config" "$backup"; fi
  # The [initial_session] table is replaced; every other line of the configuration stays as it is.
  act "greetd: start phosh-session for $U at boot ($config)" python3 - "$config" "$want" <<'PY'
import os, sys
path, table = sys.argv[1], sys.argv[2]
out, skip = [], False
for line in open(path).read().splitlines():
    header = line.strip()
    if header.startswith("[") and header.endswith("]"):
        skip = header == "[initial_session]"
    if not skip:
        out.append(line)
while out and not out[-1].strip():
    out.pop()
tmp = path + ".new"
with open(tmp, "w") as f:
    f.write("\n".join(out + ["", table, ""]))
os.chmod(tmp, os.stat(path).st_mode & 0o7777)
os.replace(tmp, path)
PY
fi

# --- Login keyring without a password ------------------------------------------------------------------------------
keyrings=$HOME_/.local/share/keyrings
keyring=$keyrings/login.keyring
empty=$'[keyring]\ndisplay-name=Login\nlock-on-idle=false\nlock-after=false'
# Written by the user (root never writes into the home), through a temporary file and a rename.
put_user() {
  printf '%s' "$2" | as_user bash -c 'set -e; install -d -m 0700 -- "$(dirname -- "$1")"
    t=$(mktemp "$1.XXXXXX"); trap "rm -f -- \"\$t\"" EXIT; cat > "$t"; chmod 0600 "$t"; mv -f -- "$t" "$1"' _ "$1"
}
if [[ -f $keyring && "$(head -c 9 "$keyring")" == "[keyring]" ]] && grep -qx 'lock-on-idle=false' "$keyring" && grep -qx 'lock-after=false' "$keyring"; then
  ok "$U's login keyring has no password"
else
  if [[ -e $keyring || -L $keyring ]]; then
    aside=$keyring.pre-autologin-$today
    n=1; while [[ -e $aside ]]; do n=$((n + 1)); aside=$keyring.pre-autologin-$today.$n; done
    act "move $U's existing login keyring aside, unopened, as $aside (autologin could never unlock it)" as_user mv -- "$keyring" "$aside"
  fi
  act "write $U's login keyring without a password ($keyring)" put_user "$keyring" "$empty"
fi
if [[ -f $keyrings/default && "$(cat "$keyrings/default")" == login ]]; then ok "$U's default keyring is login"
else act "make login $U's default keyring" put_user "$keyrings/default" login; fi

if (( DRY )); then say "dry run: no change made"; else say "autologin for $U done (the keyring takes effect at the next sign-in)"; fi

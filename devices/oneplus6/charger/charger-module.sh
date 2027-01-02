#!/bin/sh
# Install or remove the patched qcom_pmi8998_charger.ko module for the OnePlus 6
# (Mobian linux-image-6.12-sdm845). Runs ON THE PHONE as root.
#
#   charger-module.sh status         show running module and next-boot module set
#   charger-module.sh install DIR    stage DIR into updates/chariox-charger + depmod + postinst guard
#   charger-module.sh remove         remove updates/chariox-charger + postinst guard + depmod (stock loads)
#
# Takes effect on the next boot; the stock module under /lib/modules/<release>/kernel is never modified.
# Refuses to install unless SHA256SUMS, kernel release, build (uname -v), and vermagic all match exactly.
set -eu
UPD_NAME=chariox-charger
MODULE=qcom_pmi8998_charger
HOOK=${CHARIOX_CHARGER_HOOK:-/etc/kernel/postinst.d/00-chariox-charger}
MOD_ROOT=${CHARIOX_MOD_ROOT:-/lib/modules}
REL=${CHARIOX_KERNEL_REL:-$(uname -r)}
BUILD=${CHARIOX_KERNEL_BUILD:-$(uname -v)}
STOCK=$MOD_ROOT/$REL/kernel/drivers/power/supply
UPD=$MOD_ROOT/$REL/updates/$UPD_NAME
DEPMOD_BIN=${CHARIOX_DEPMOD_BIN:-depmod}
MODINFO_BIN=${CHARIOX_MODINFO_BIN:-modinfo}

say() { echo "charger-module: $*"; }
die() { say "$*" >&2; exit 1; }

# Enforce root when targeting default system paths; allow unprivileged isolated test roots.
if [ "$MOD_ROOT" = /lib/modules ] || [ "$HOOK" = /etc/kernel/postinst.d/00-chariox-charger ]; then
	[ "$(id -u)" = 0 ] || die "run as root"
fi

stock_file() {
	for f in "$STOCK/$MODULE.ko" "$STOCK/$MODULE.ko.xz" "$STOCK/$MODULE.ko.zst"; do
		[ -f "$f" ] && { echo "$f"; return 0; }
	done
	return 1
}

manifest() { sed -n "s/^$2=//p" "$1/MANIFEST"; }

check_module() {
	dir=$1
	[ -f "$dir/MANIFEST" ] && [ -f "$dir/SHA256SUMS" ] || die "$dir has no MANIFEST and SHA256SUMS: not a build of build-module.sh"
	(cd "$dir" && sha256sum --quiet -c SHA256SUMS) || die "checksum mismatch in $dir (SHA256SUMS): module artifact is damaged; nothing was installed"
	want_rel=$(manifest "$dir" release)
	want_build=$(manifest "$dir" build)
	if [ "$want_rel" != "$REL" ] || [ "$want_build" != "$BUILD" ]; then
		die "built for kernel $want_rel ($want_build); this phone runs $REL ($BUILD). Nothing was installed."
	fi
	[ -f "$dir/$MODULE.ko" ] || die "$dir is missing $MODULE.ko; nothing was installed"
	stock=$(stock_file) || die "this kernel has no stock $MODULE module under $STOCK; nothing was installed"
	have=$("$MODINFO_BIN" -F vermagic "$dir/$MODULE.ko")
	want=$("$MODINFO_BIN" -F vermagic "$stock")
	[ "$have" = "$want" ] || die "$MODULE.ko has vermagic '$have' but this kernel needs '$want'. Nothing was installed."
}

write_hook() {
	hook_dir=$(dirname "$HOOK")
	mkdir -p "$hook_dir"
	cat > "$HOOK.new" <<EOF
#!/bin/sh
# Installed by charger-module.sh: $UPD matches kernel build "$BUILD" only.
# A kernel upgrade keeps the release name but changes symbol CRCs.
[ "\$1" = "$REL" ] || exit 0
[ -d "$UPD" ] || exit 0
rm -rf "${UPD:?}"
$DEPMOD_BIN "$REL" || true
echo "chariox-charger: removed $UPD after kernel image change; stock $MODULE loads next boot." >&2
EOF
	chmod 755 "$HOOK.new"
	mv -f "${HOOK:?}.new" "${HOOK:?}"
}

boot_set() {
	if [ -f "$UPD/$MODULE.ko" ]; then echo "patched ($UPD/$MODULE.ko)"; else echo stock; fi
}

loaded_state() {
	if [ -d "/sys/module/$MODULE" ]; then echo loaded; else echo not-loaded; fi
}

case "${1:-status}" in
status)
	say "kernel $REL ($BUILD)"
	say "module $MODULE now: $(loaded_state)"
	say "next start loads: $(boot_set)"
	if [ -d "$UPD" ] && [ ! -x "$HOOK" ]; then say "WARNING: no kernel-upgrade guard ($HOOK); run install again"; fi
	;;
install)
	src=${2:?usage: charger-module.sh install DIR}
	src=$(cd "$src" && pwd)
	check_module "$src"
	if [ -d "$UPD" ] && (cd "$UPD" && sha256sum --quiet -c "$src/SHA256SUMS" >/dev/null 2>&1) && [ -x "$HOOK" ]; then
		say "already installed: $UPD matches $src"
		exit 0
	fi
	stage="${UPD:?}.new"
	rm -rf "${stage:?}"
	mkdir -p "$stage"
	trap 'rm -rf "${stage:?}"' EXIT
	cp "$src/$MODULE.ko" "$src/MANIFEST" "$src/SHA256SUMS" "$stage/"
	rm -rf "${UPD:?}"
	mv "${stage:?}" "${UPD:?}"
	trap - EXIT
	if ! "$DEPMOD_BIN" "$REL"; then
		rm -rf "${UPD:?}"
		"$DEPMOD_BIN" "$REL" || true
		die "depmod failed; rolled back $UPD so stock $MODULE stays active"
	fi
	write_hook
	say "installed $(manifest "$UPD" patches) to $UPD; takes effect on next boot ('remove' undoes it)"
	say "kernel-upgrade guard: $HOOK"
	;;
remove)
	rm -rf "${UPD:?}"
	rm -f "$HOOK"
	"$DEPMOD_BIN" "$REL" || die "depmod failed"
	say "removed $UPD; next boot loads stock $MODULE"
	;;
*)
	die "usage: $0 status | install DIR | remove"
	;;
esac

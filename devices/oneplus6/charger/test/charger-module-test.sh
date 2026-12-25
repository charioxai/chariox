#!/bin/sh
# Isolated test of devices/oneplus6/charger/charger-module.sh (install, validation refusals,
# depmod rollback, idempotency, kernel postinst guard, and remove rollback).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
CHARGER_DIR=$(cd "$HERE/.." && pwd)
SCRIPT="$CHARGER_DIR/charger-module.sh"

TMP=$(mktemp -d)
trap 'rm -rf "${TMP:?}"' EXIT

REL=6.12-sdm845
BUILD="#6.12.49-1 SMP PREEMPT Thu Sep 25 16:08:32 UTC 2025"
VERMAGIC="$REL SMP preempt mod_unload modversions aarch64"

MOD_ROOT="$TMP/lib/modules"
STOCK_DIR="$MOD_ROOT/$REL/kernel/drivers/power/supply"
HOOK="$TMP/etc/kernel/postinst.d/00-chariox-charger"
BIN="$TMP/bin"
DEPMOD_LOG="$TMP/depmod.log"
mkdir -p "$STOCK_DIR" "$BIN"
printf 'vermagic=%s\n' "$VERMAGIC" > "$STOCK_DIR/qcom_pmi8998_charger.ko"

cat > "$BIN/modinfo" <<'SH'
#!/bin/sh
set -eu
[ "$1" = "-F" ] && [ "$2" = "vermagic" ] || exit 1
sed -n 's/^vermagic=//p' "$3"
SH
chmod 755 "$BIN/modinfo"

cat > "$BIN/depmod" <<SH
#!/bin/sh
set -eu
echo "\$*" >> "$DEPMOD_LOG"
if [ -f "$TMP/fail-depmod" ]; then
	rm -f "$TMP/fail-depmod"
	exit 1
fi
SH
chmod 755 "$BIN/depmod"

run_mod() {
	CHARIOX_MOD_ROOT="$MOD_ROOT" \
	CHARIOX_CHARGER_HOOK="$HOOK" \
	CHARIOX_KERNEL_REL="$REL" \
	CHARIOX_KERNEL_BUILD="$BUILD" \
	CHARIOX_DEPMOD_BIN="$BIN/depmod" \
	CHARIOX_MODINFO_BIN="$BIN/modinfo" \
	sh "$SCRIPT" "$@"
}

make_artifact() {
	dir=$1
	art_rel=$2
	art_build=$3
	art_vm=$4
	rm -rf "${dir:?}"
	mkdir -p "$dir"
	printf 'vermagic=%s\n' "$art_vm" > "$dir/qcom_pmi8998_charger.ko"
	cat > "$dir/MANIFEST" <<EOF
release=$art_rel
build=$art_build
vermagic=$art_vm
patches=0001-power-supply-qcom_pmi8998_charger-fix-jeita-inhibit-usbc-health.patch
EOF
	(cd "$dir" && sha256sum -- qcom_pmi8998_charger.ko MANIFEST > SHA256SUMS)
}

# 1. Initial status is stock
run_mod status | grep -F "next start loads: stock"

# 2. Refuses tampered checksum
make_artifact "$TMP/bad-sum" "$REL" "$BUILD" "$VERMAGIC"
echo "tampered" >> "$TMP/bad-sum/qcom_pmi8998_charger.ko"
if run_mod install "$TMP/bad-sum" >/dev/null 2>&1; then exit 1; fi
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]

# 3. Refuses wrong kernel build
make_artifact "$TMP/bad-build" "$REL" "#6.12.50-1 SMP PREEMPT" "$VERMAGIC"
if run_mod install "$TMP/bad-build" >/dev/null 2>&1; then exit 1; fi
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]

# 4. Refuses wrong vermagic
make_artifact "$TMP/bad-vm" "$REL" "$BUILD" "6.12-sdm845 SMP preempt aarch64"
if run_mod install "$TMP/bad-vm" >/dev/null 2>&1; then exit 1; fi
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]

# 5. Rollback on depmod failure
make_artifact "$TMP/good" "$REL" "$BUILD" "$VERMAGIC"
: > "$DEPMOD_LOG"
touch "$TMP/fail-depmod"
if run_mod install "$TMP/good" >/dev/null 2>&1; then exit 1; fi
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]
[ ! -e "$HOOK" ]
[ "$(wc -l < "$DEPMOD_LOG")" = 2 ]

# 6. Clean install + status + idempotent second install
: > "$DEPMOD_LOG"
run_mod install "$TMP/good"
[ -f "$MOD_ROOT/$REL/updates/chariox-charger/qcom_pmi8998_charger.ko" ]
[ -x "$HOOK" ]
[ "$(wc -l < "$DEPMOD_LOG")" = 1 ]
run_mod status | grep -F "next start loads: patched"
run_mod install "$TMP/good" | grep -F "already installed"
[ "$(wc -l < "$DEPMOD_LOG")" = 1 ]

# 7. Kernel postinst guard ignores other releases and cleans matching release
"$HOOK" "6.12-other"
[ -f "$MOD_ROOT/$REL/updates/chariox-charger/qcom_pmi8998_charger.ko" ]
"$HOOK" "$REL"
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]
[ "$(wc -l < "$DEPMOD_LOG")" = 2 ]

# 8. Re-install and remove rollback
run_mod install "$TMP/good"
run_mod remove
[ ! -e "$MOD_ROOT/$REL/updates/chariox-charger" ]
[ ! -e "$HOOK" ]
run_mod status | grep -F "next start loads: stock"

# 9. Non-root still refused on default system paths
if [ "$(id -u)" != 0 ]; then
	if sh "$SCRIPT" status >/dev/null 2>&1; then exit 1; fi
fi

echo "PASS: charger-module.sh validation, rollback, idempotency, postinst hook, and remove verified"

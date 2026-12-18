#!/bin/sh
# Build the patched qcom_pmi8998_charger.ko module for the OnePlus 6 (Mobian trixie,
# linux-image-6.12-sdm845 6.12.49-1).
#
#   build-module.sh OUT [WORK]                  Native build on the phone (rebuilds Module.symvers
#                                               from /lib/modules/6.12-sdm845 via gen-symvers.py).
#   build-module.sh --cross OUT [WORK]          Offline arm64 cross-build producing an installable
#                                               artifact; requires SYMVERS=/path/to/Module.symvers,
#                                               KERNEL_CONFIG=/path/to/config-6.12-sdm845, and
#                                               KERNEL_BUILD='<uname -v>'.
#   build-module.sh --compile-check [WORK]      Offline arm64 W=1 compile & vermagic check without
#                                               Module.symvers (does not emit an installable artifact).
set -eu
REL=6.12-sdm845
PACKAGE=linux-image-$REL
PACKAGE_VERSION=6.12.49-1
TAG=mobian/sdm845-$PACKAGE_VERSION
REPO=${KERNEL_REPO:-https://salsa.debian.org/Mobian-team/devices/kernels/qcom-linux.git}
HERE=$(cd "$(dirname "$0")" && pwd)
SYMVERS_GEN=$(cd "$HERE/../call-audio" && pwd)/gen-symvers.py

abs_path() {
	case "$1" in
	/*) printf '%s\n' "$1" ;;
	*) printf '%s/%s\n' "$PWD" "$1" ;;
	esac
}

MODE=native
case "${1:-}" in
--cross)
	MODE=cross
	shift
	;;
--compile-check)
	MODE=compile-check
	shift
	;;
esac

if [ "$MODE" = compile-check ]; then
	OUT=""
	WORK=$(abs_path "${1:-/root/chariox-charger-build}")
else
	OUT=$(abs_path "${1:?usage: build-module.sh [--cross] OUT [WORK] | build-module.sh --compile-check [WORK]}")
	WORK=$(abs_path "${2:-/root/chariox-charger-build}")
fi

[ -n "${SYMVERS:-}" ] && SYMVERS=$(abs_path "$SYMVERS")
[ -n "${KERNEL_CONFIG:-}" ] && KERNEL_CONFIG=$(abs_path "$KERNEL_CONFIG")
[ -n "${KERNEL_SRC:-}" ] && KERNEL_SRC=$(abs_path "$KERNEL_SRC")

die() { echo "build-module: $*" >&2; exit 1; }

if [ "$MODE" = native ]; then
	[ "$(uname -r)" = "$REL" ] || die "this phone runs kernel $(uname -r); this build is for $REL ($PACKAGE $PACKAGE_VERSION). Nothing was built."
	have=$(dpkg-query -W -f '${Version}' "$PACKAGE" 2>/dev/null || true)
	[ "$have" = "$PACKAGE_VERSION" ] || die "this phone has $PACKAGE ${have:-not installed}; the patch and kernel tag are for $PACKAGE_VERSION. Nothing was built."
	stock_vermagic=$(modinfo -F vermagic "/lib/modules/$REL/kernel/drivers/power/supply/qcom_pmi8998_charger.ko"*)
	kbuild_ver=$(uname -v)
	MAKE="make CC=gcc-12 KERNELRELEASE=$REL"
else
	if [ "$MODE" = cross ]; then
		[ -n "${SYMVERS:-}" ] && [ -f "$SYMVERS" ] || die "--cross requires SYMVERS=/path/to/Module.symvers (from gen-symvers.py on the target phone)"
		[ -n "${KERNEL_CONFIG:-}" ] && [ -f "$KERNEL_CONFIG" ] || die "--cross requires KERNEL_CONFIG=/path/to/config-$REL (from /boot/config-$REL on the target phone)"
		[ -n "${KERNEL_BUILD:-}" ] || die "--cross requires KERNEL_BUILD set to the target phone's uname -v"
	fi
	stock_vermagic=${EXPECTED_VERMAGIC:-"$REL SMP preempt mod_unload modversions aarch64"}
	kbuild_ver=${KERNEL_BUILD:-""}
	MAKE="make ARCH=arm64 CROSS_COMPILE=${CROSS_COMPILE:-aarch64-linux-gnu-} KERNELRELEASE=$REL"
fi

mkdir -p "$WORK"
cd "$WORK"
if [ ! -d linux ]; then
	if [ -n "${KERNEL_SRC:-}" ] && [ -d "$KERNEL_SRC" ]; then
		git clone --depth 1 --branch "$TAG" "$KERNEL_SRC" linux
	else
		git clone --depth 1 --branch "$TAG" "$REPO" linux
	fi
	cd linux
	git config user.email charger@chariox.invalid
	git config user.name "Chariox charger build"
	git checkout -q -b chariox/charger
	for p in $(grep -v '^#' debian/patches/series); do
		git apply --index "debian/patches/$p"
	done
	git commit -q -m "Apply debian/patches series of $TAG"
	git am "$HERE"/patches/0001-*.patch
	cd ..
fi
cd linux

if [ "$MODE" = native ]; then
	cp "/boot/config-$REL" .config
	$MAKE olddefconfig
elif [ "$MODE" = cross ]; then
	cp "$KERNEL_CONFIG" .config
	$MAKE olddefconfig
else
	if [ -n "${KERNEL_CONFIG:-}" ] && [ -f "$KERNEL_CONFIG" ]; then
		cp "$KERNEL_CONFIG" .config
		$MAKE olddefconfig
	else
		$MAKE sdm845_defconfig
	fi
fi

$MAKE -j"$(nproc)" modules_prepare
if [ "$MODE" = native ]; then
	python3 "$SYMVERS_GEN" "/lib/modules/$REL" > Module.symvers
	$MAKE -j"$(nproc)" W=1 M=drivers/power/supply qcom_pmi8998_charger.ko
elif [ "$MODE" = cross ]; then
	cp "$SYMVERS" Module.symvers
	$MAKE -j"$(nproc)" W=1 M=drivers/power/supply qcom_pmi8998_charger.ko
else
	rm -f Module.symvers
	$MAKE -j"$(nproc)" W=1 KBUILD_MODPOST_WARN=1 M=drivers/power/supply qcom_pmi8998_charger.ko
fi

ko=drivers/power/supply/qcom_pmi8998_charger.ko
got=$(modinfo -F vermagic "$ko")
[ "$got" = "$stock_vermagic" ] || die "qcom_pmi8998_charger.ko vermagic '$got' != expected '$stock_vermagic'"

if [ "$MODE" = compile-check ]; then
	echo "compile-check passed: $ko (vermagic: $got)"
	exit 0
fi

stage="${OUT:?}.new"
rm -rf "${stage:?}"
mkdir -p "$stage"
cp "$ko" "$stage/"
{
	echo "release=$REL"
	echo "build=$kbuild_ver"
	echo "vermagic=$got"
	echo "package=$PACKAGE $PACKAGE_VERSION"
	echo "patches=$(cd "$HERE/patches" && ls 0001-*.patch | tr '\n' ' ' | sed 's/ $//')"
	echo "source=$REPO $TAG $(git rev-parse HEAD)"
} > "$stage/MANIFEST"
(cd "$stage" && sha256sum -- qcom_pmi8998_charger.ko MANIFEST > SHA256SUMS)

rm -rf "${OUT:?}"
mv "${stage:?}" "${OUT:?}"
echo "built: $OUT (install with: charger-module.sh install $OUT, then restart the phone)"

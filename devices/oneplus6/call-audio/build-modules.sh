#!/bin/sh
# Build the call-audio sound modules natively ON THE PHONE, for exactly the kernel it runs (OnePlus 6, Mobian
# trixie, linux-image-6.12-sdm845 6.12.49-1). About 10 minutes the first time. Needs git make gcc-12 bc flex bison
# python3 (apt-get install --no-install-recommends git make gcc-12 bc flex bison: no package is upgraded by it).
#
#   build-modules.sh OUT [WORK]     OUT receives the .ko files, MANIFEST and SHA256SUMS (call-audio-modules.sh
#                                   install OUT); WORK keeps the kernel tree between builds (default /root/chariox-call-audio-build)
#
# The source is the Debian kernel the image was built from: Mobian's qcom-linux at the tag of the installed
# package, with its debian/patches series, plus patches/0002-0007 of this directory (0001 changes apr.c, which is
# built into the kernel image, so it is not part of a module build). linux-headers for 6.12.49-1 is no longer
# published and the kernel has CONFIG_MODVERSIONS=y, so Module.symvers is rebuilt from the symbol CRCs recorded in
# the stock modules (gen-symvers.py).
set -eu
REL=6.12-sdm845
PACKAGE=linux-image-$REL
PACKAGE_VERSION=6.12.49-1
TAG=mobian/sdm845-$PACKAGE_VERSION
REPO=https://salsa.debian.org/Mobian-team/devices/kernels/qcom-linux.git
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${1:?usage: build-modules.sh OUT [WORK]}
WORK=${2:-/root/chariox-call-audio-build}
MAKE="make CC=gcc-12 KERNELRELEASE=$REL"

die() { echo "build-modules: $*" >&2; exit 1; }

# The modules must match the running kernel build to the symbol CRC: refuse anything else.
[ "$(uname -r)" = "$REL" ] || die "this phone runs kernel $(uname -r); this build is for $REL ($PACKAGE $PACKAGE_VERSION). Nothing was built."
have=$(dpkg-query -W -f '${Version}' "$PACKAGE" 2>/dev/null || true)
[ "$have" = "$PACKAGE_VERSION" ] || die "this phone has $PACKAGE ${have:-not installed}; the patches and the kernel tag are for $PACKAGE_VERSION. Nothing was built. Port the patches to the new kernel tag first."
stock_vermagic=$(modinfo -F vermagic "/lib/modules/$REL/kernel/sound/soc/qcom/qdsp6/q6voice.ko"*)

mkdir -p "$WORK"
cd "$WORK"
if [ ! -d linux ]; then
	git clone --depth 1 --branch "$TAG" "$REPO" linux
	cd linux
	git config user.email call-audio@chariox.invalid
	git config user.name "Chariox call-audio build"
	git checkout -q -b chariox/call-audio
	# The Debian source is upstream plus a quilt series.
	for p in $(grep -v '^#' debian/patches/series); do git apply --index "debian/patches/$p"; done
	git commit -q -m "Apply debian/patches series of $TAG"
	git am "$HERE"/patches/000[2-9]-*.patch
	cd ..
fi
cd linux
cp "/boot/config-$REL" .config
$MAKE olddefconfig
$MAKE -j"$(nproc)" modules_prepare
python3 "$HERE/gen-symvers.py" "/lib/modules/$REL" > Module.symvers
$MAKE -j"$(nproc)" W=1 M=sound/soc/qcom modules
# Only the codec module patches 0006-0007 change, not the whole codecs directory.
$MAKE W=1 M=sound/soc/codecs snd-soc-wcd934x.ko

stage="${OUT:?}.new"
rm -rf "${stage:?}"
mkdir -p "$stage"
# The modules the patches change; the others of the directory are the same as stock.
for m in snd-q6dsp-common q6afe q6asm q6adm q6afe-dai q6routing q6asm-dai q6cvs q6voice q6voice-dai; do
	cp "sound/soc/qcom/qdsp6/$m.ko" "$stage/"
done
cp sound/soc/qcom/snd-soc-sdm845.ko sound/soc/codecs/snd-soc-wcd934x.ko "$stage/"
for ko in "$stage"/*.ko; do
	got=$(modinfo -F vermagic "$ko")
	[ "$got" = "$stock_vermagic" ] || die "$(basename "$ko") was built with vermagic '$got', the kernel has '$stock_vermagic'; nothing was written to $OUT"
done
{
	echo "release=$REL"
	echo "build=$(uname -v)"
	echo "vermagic=$stock_vermagic"
	echo "package=$PACKAGE $PACKAGE_VERSION"
	echo "patches=$(cd "$HERE/patches" && ls 000[2-9]-*.patch | tr '\n' ' ' | sed 's/ $//')"
	echo "source=$REPO $TAG $(git rev-parse HEAD)"
} > "$stage/MANIFEST"
(cd "$stage" && sha256sum -- *.ko MANIFEST > SHA256SUMS)
rm -rf "${OUT:?}"
mv "${stage:?}" "${OUT:?}"
echo "built: $OUT (on the phone: call-audio-modules.sh install $OUT, then restart the phone)"

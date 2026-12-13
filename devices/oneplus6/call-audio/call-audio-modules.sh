#!/bin/sh
# In-call record/playback sound modules for the OnePlus 6 (Mobian linux-image-6.12-sdm845). Runs ON THE PHONE as
# root. The modules come from build-modules.sh: a directory with the .ko files, MANIFEST and SHA256SUMS.
#
#   call-audio-modules.sh status          which set boot loads and which is loaded now
#   call-audio-modules.sh install DIR     boot loads the modules of DIR from the next start (updates/ + depmod)
#   call-audio-modules.sh remove          boot loads the stock modules again from the next start
#
# Both take effect at the next start of the phone; nothing loaded now is touched. The stock modules under
# /lib/modules/<release>/kernel are never changed, and no initramfs or boot image is rebuilt.
#
# install refuses, and changes nothing, unless the modules were built for exactly the running kernel: the same
# release, the same build (uname -v) and the same vermagic as its stock sound modules. A Mobian kernel upgrade keeps
# the release name but changes the symbol CRCs, so modules of another build would fail to load and the phone would
# start without a sound card. For the same reason install adds a kernel postinst hook that removes the modules when
# a kernel image is installed.
set -eu
UPD_NAME=chariox-call-audio
HOOK=/etc/kernel/postinst.d/00-chariox-call-audio
# Module name and its stock place relative to sound/soc/qcom: the same set build-modules.sh builds.
MODULES="snd-q6dsp-common:qdsp6 q6afe:qdsp6 q6asm:qdsp6 q6adm:qdsp6 q6afe-dai:qdsp6 q6routing:qdsp6 q6asm-dai:qdsp6 q6cvs:qdsp6 q6voice:qdsp6 q6voice-dai:qdsp6 snd-soc-sdm845:. snd-soc-wcd934x:../codecs"

say() { echo "call-audio-modules: $*"; }
die() { say "$*" >&2; exit 1; }

[ "$(id -u)" = 0 ] || die "run as root"
REL=$(uname -r)
BUILD=$(uname -v)
STOCK=/lib/modules/$REL/kernel/sound/soc/qcom
UPD=/lib/modules/$REL/updates/$UPD_NAME

stock_file() { # name place
	for f in "$STOCK/$2/$1.ko" "$STOCK/$2/$1.ko.xz" "$STOCK/$2/$1.ko.zst"; do
		[ -f "$f" ] && { echo "$f"; return 0; }
	done
	return 1
}

manifest() { sed -n "s/^$2=//p" "$1/MANIFEST"; }

# Every check of install, before anything changes. Prints what is wrong and what to do.
check_modules() {
	dir=$1
	[ -f "$dir/MANIFEST" ] && [ -f "$dir/SHA256SUMS" ] || die "$dir has no MANIFEST and SHA256SUMS: not a build of build-modules.sh"
	(cd "$dir" && sha256sum --quiet -c SHA256SUMS) || die "checksum mismatch in $dir (SHA256SUMS): the modules are damaged; nothing was installed"
	want_rel=$(manifest "$dir" release)
	want_build=$(manifest "$dir" build)
	if [ "$want_rel" != "$REL" ] || [ "$want_build" != "$BUILD" ]; then
		die "these modules were built for kernel $want_rel ($want_build); this phone runs $REL ($BUILD). Nothing was installed and the phone keeps its stock sound modules. Rebuild them on this phone with build-modules.sh (or install the kernel they were built for), then run install again."
	fi
	for entry in $MODULES; do
		name=${entry%%:*}
		[ -f "$dir/$name.ko" ] || die "$dir is missing $name.ko; nothing was installed"
		stock=$(stock_file "$name" "${entry#*:}") || die "this kernel has no stock $name module under $STOCK; nothing was installed"
		have=$(modinfo -F vermagic "$dir/$name.ko")
		want=$(modinfo -F vermagic "$stock")
		[ "$have" = "$want" ] || die "$name.ko has vermagic '$have' but this kernel needs '$want'. Nothing was installed and the phone keeps its stock sound modules. Rebuild the modules on this phone with build-modules.sh, then run install again."
	done
}

write_hook() {
	cat > "$HOOK.new" <<EOF
#!/bin/sh
# Installed by call-audio-modules.sh: the sound modules in $UPD match the kernel build
# "$BUILD" only. A new kernel image keeps the release name but changes the symbol CRCs.
[ "\$1" = "$REL" ] || exit 0
[ -d "$UPD" ] || exit 0
rm -rf "${UPD:?}"
depmod "$REL" || true
echo "chariox-call-audio: removed the call-audio sound modules (kernel image changed); stock modules load at the next start. Rebuild them with build-modules.sh for the new kernel." >&2
EOF
	chmod 755 "$HOOK.new"
	mv -f "${HOOK:?}.new" "${HOOK:?}"
}

boot_set() {
	if [ -d "$UPD" ]; then echo "call-audio modules ($UPD)"; else echo stock; fi
}

loaded_set() {
	if amixer -c 0 controls 2>/dev/null | grep -q 'Incall Playback'; then
		echo call-audio
	elif [ -d /sys/module/q6afe ]; then
		echo stock
	else
		echo none
	fi
}

case "${1:-status}" in
status)
	say "kernel $REL ($BUILD)"
	say "loaded now: $(loaded_set)"
	say "next start loads: $(boot_set)"
	if [ -d "$UPD" ] && [ ! -x "$HOOK" ]; then say "WARNING: no kernel-upgrade guard ($HOOK); run install again"; fi
	;;
install)
	src=${2:?usage: call-audio-modules.sh install DIR}
	src=$(cd "$src" && pwd)
	check_modules "$src"
	if [ -d "$UPD" ] && (cd "$UPD" && sha256sum --quiet -c "$src/SHA256SUMS" >/dev/null 2>&1) && [ -x "$HOOK" ]; then
		say "already installed: $UPD matches $src"
		exit 0
	fi
	# Staged beside its place and renamed into it: updates/ holds the whole set or nothing.
	stage="${UPD:?}.new"
	rm -rf "${stage:?}"
	mkdir -p "$stage"
	trap 'rm -rf "${stage:?}"' EXIT
	for entry in $MODULES; do cp "$src/${entry%%:*}.ko" "$stage/"; done
	cp "$src/MANIFEST" "$src/SHA256SUMS" "$stage/"
	rm -rf "${UPD:?}"
	mv "${stage:?}" "${UPD:?}"
	trap - EXIT
	if ! depmod "$REL"; then
		rm -rf "${UPD:?}"
		depmod "$REL" || true
		die "depmod failed; the modules were taken out again and the phone keeps its stock sound modules"
	fi
	write_hook
	say "installed $(manifest "$UPD" patches) to $UPD; they load at the next start of the phone ('remove' undoes it)"
	say "kernel-upgrade guard: $HOOK"
	;;
remove)
	rm -rf "${UPD:?}"
	rm -f "$HOOK"
	depmod "$REL" || die "depmod failed"
	say "removed $UPD; the next start loads the stock sound modules"
	;;
*)
	die "usage: $0 status | install DIR | remove"
	;;
esac

<!-- SPDX-FileCopyrightText: Upstream package authors -->
<!-- SPDX-License-Identifier: LicenseRef-Third-Party-Texts -->
Packages in the x86-64 Linux desktop image

This list gives each installed package name and version once per package
manager. It includes the base image and the programs installed for providers.
The licence labels come from package metadata. Bundled components can have
their own terms. See also the separate entries for Selkies, its capture
libraries, Debian video libraries and the display codecs.

Base image programs

Node.js v22.23.2 · /usr/local/LICENSE
Yarn 1.22.22 · /opt/yarn-v1.22.22/LICENSE

JavaScript packages

Look under /usr/local/lib/node_modules and /opt/chariox-toolchain/node_modules,
including nested node_modules directories. The provider commands are claude
(@anthropic-ai/claude-code), codex (@openai/codex) and opencode (@opencode/cli).
Claude Code has separate terms at https://code.claude.com/docs/en/legal-and-compliance.
The Linux x64 package installed as @openai/codex-linux-x64 declares its name
as @openai/codex. It includes ripgrep, Bubblewrap, Zsh and voice components
including GStreamer, GLib and Opus.

@anthropic-ai/claude-code 2.1.296 · Anthropic terms, see LICENSE.md
@anthropic-ai/claude-code-linux-x64 2.1.296 · Anthropic terms, see LICENSE.md
@anthropic-ai/claude-code-linux-x64-musl 2.1.296 · Anthropic terms, see LICENSE.md
@isaacs/cliui 8.0.2 · ISC
@isaacs/fs-minipass 4.0.1 · ISC
@isaacs/string-locale-compare 1.1.0 · ISC
@npmcli/agent 3.0.0 · ISC (no separate licence file found)
@npmcli/arborist 8.0.5 · ISC
@npmcli/config 9.0.0 · ISC
@npmcli/fs 4.0.0 · ISC
@npmcli/git 6.0.3 · ISC
@npmcli/installed-package-contents 3.0.0 · ISC
@npmcli/map-workspaces 4.0.2 · ISC
@npmcli/metavuln-calculator 8.0.1 · ISC
@npmcli/name-from-folder 3.0.0 · ISC
@npmcli/node-gyp 4.0.0 · ISC
@npmcli/package-json 6.2.0 · ISC
@npmcli/promise-spawn 8.0.3 · ISC
@npmcli/query 4.0.1 · ISC
@npmcli/redact 3.2.2 · ISC
@npmcli/run-script 9.1.0 · ISC
@openai/codex 0.159.3 · Apache-2.0 (no separate licence file found)
@openai/codex 0.159.3-linux-x64 · Apache-2.0 (no separate licence file found)
@opencode/cli 2.6.7 · MIT
@opencode/cli-linux-x64 2.6.7 · see @opencode/cli (no separate licence file found)
@opencode/cli-linux-x64-baseline 2.6.7 · see @opencode/cli (no separate licence file found)
@opencode/cli-linux-x64-baseline-musl 2.6.7 · see @opencode/cli (no separate licence file found)
@opencode/cli-linux-x64-musl 2.6.7 · see @opencode/cli (no separate licence file found)
@pkgjs/parseargs 0.11.0 · MIT
@reflink/reflink 0.1.19 · MIT (no separate licence file found)
@reflink/reflink-darwin-arm64 0.1.19 · MIT (no separate licence file found)
@reflink/reflink-darwin-x64 0.1.19 · MIT (no separate licence file found)
@reflink/reflink-win32-arm64-msvc 0.1.19 · MIT (no separate licence file found)
@reflink/reflink-win32-x64-msvc 0.1.19 · MIT (no separate licence file found)
@sigstore/bundle 3.1.0 · Apache-2.0
@sigstore/core 2.0.0 · Apache-2.0
@sigstore/protobuf-specs 0.4.3 · Apache-2.0
@sigstore/sign 3.1.0 · Apache-2.0
@sigstore/tuf 3.1.1 · Apache-2.0
@sigstore/verify 2.1.1 · Apache-2.0 (no separate licence file found)
@tufjs/canonical-json 2.0.0 · MIT
@tufjs/models 3.0.1 · MIT
abbrev 3.0.1 · ISC
abbrev 4.0.0 · ISC
agent-base 7.1.4 · MIT
ansi-regex 5.0.1 · MIT
ansi-regex 6.2.2 · MIT
ansi-styles 4.3.0 · MIT
ansi-styles 6.2.3 · MIT
aproba 2.1.0 · ISC
archy 1.0.0 · MIT
balanced-match 1.0.2 · MIT
bin-links 5.0.0 · ISC
binary-extensions 2.3.0 · MIT
brace-expansion 2.0.2 · MIT
cacache 19.0.1 · ISC
chalk 5.6.2 · MIT
chownr 3.0.0 · BlueOak-1.0.0
ci-info 4.4.0 · MIT
cidr-regex 4.1.3 · BSD-2-Clause
cli-columns 4.0.0 · MIT
cmd-shim 7.0.0 · ISC
color-convert 2.0.1 · MIT
color-name 1.1.4 · MIT
common-ancestor-path 1.0.1 · ISC
corepack 0.34.6 · MIT
cross-spawn 7.0.6 · MIT
cssesc 3.0.0 · MIT
debug 4.4.3 · MIT
diff 5.2.2 · BSD-3-Clause
eastasianwidth 0.2.0 · MIT (no separate licence file found)
emoji-regex 8.0.0 · MIT
emoji-regex 9.2.2 · MIT
encoding 0.1.13 · MIT
env-paths 2.2.1 · MIT
err-code 2.0.3 · MIT (no separate licence file found)
exponential-backoff 3.1.3 · Apache-2.0
fastest-levenshtein 1.0.16 · MIT
fdir 6.5.0 · MIT
foreground-child 3.3.1 · ISC
fs-minipass 3.0.3 · ISC
glob 10.5.0 · ISC
graceful-fs 4.2.11 · ISC
hosted-git-info 8.1.0 · ISC
http-cache-semantics 4.2.0 · BSD-2-Clause
http-proxy-agent 7.0.2 · MIT
https-proxy-agent 7.0.6 · MIT
iconv-lite 0.6.3 · MIT
ignore-walk 7.0.0 · ISC
imurmurhash 0.1.4 · MIT (no separate licence file found)
ini 5.0.0 · ISC
init-package-json 7.0.2 · ISC
ip-address 10.1.0 · MIT
ip-regex 5.0.0 · MIT
is-cidr 5.1.1 · BSD-2-Clause
is-fullwidth-code-point 3.0.0 · MIT
isexe 2.0.0 · ISC
isexe 3.1.5 · BlueOak-1.0.0
isexe 4.0.0 · BlueOak-1.0.0 (no separate licence file found)
jackspeak 3.4.3 · BlueOak-1.0.0
json-parse-even-better-errors 4.0.0 · MIT
json-stringify-nice 1.1.4 · ISC
jsonparse 1.3.1 · MIT
just-diff 6.0.2 · MIT
just-diff-apply 5.5.0 · MIT
libnpmaccess 9.0.0 · ISC
libnpmdiff 7.0.5 · ISC
libnpmexec 9.0.5 · ISC
libnpmfund 6.0.5 · ISC
libnpmhook 11.0.0 · ISC
libnpmorg 7.0.0 · ISC
libnpmpack 8.0.5 · ISC
libnpmpublish 10.0.2 · ISC
libnpmsearch 8.0.0 · ISC
libnpmteam 7.0.0 · ISC
libnpmversion 7.0.0 · ISC
lru-cache 10.4.3 · ISC
make-fetch-happen 14.0.3 · ISC
minimatch 9.0.9 · ISC
minipass 3.3.6 · ISC
minipass 7.1.3 · BlueOak-1.0.0
minipass-collect 2.0.1 · ISC
minipass-fetch 4.0.1 · MIT
minipass-flush 1.0.5 · ISC
minipass-pipeline 1.2.4 · ISC
minipass-sized 1.0.3 · ISC
minizlib 3.1.0 · MIT
ms 2.1.3 · MIT
mute-stream 2.0.0 · ISC
negotiator 1.0.0 · MIT
node-gyp 11.5.0 · MIT
node-gyp 12.3.0 · MIT
nopt 8.1.0 · ISC
nopt 9.0.0 · ISC
normalize-package-data 7.0.1 · BSD-2-Clause
npm 10.9.8 · Artistic-2.0
npm-audit-report 6.0.0 · ISC
npm-bundled 4.0.0 · ISC
npm-install-checks 7.1.2 · BSD-2-Clause
npm-normalize-package-bin 4.0.0 · ISC
npm-package-arg 12.0.2 · ISC
npm-packlist 9.0.0 · ISC
npm-pick-manifest 10.0.0 · ISC
npm-profile 11.0.1 · ISC
npm-registry-fetch 18.0.2 · ISC
npm-user-validate 3.0.0 · BSD-2-Clause
p-map 7.0.4 · MIT
package-json-from-dist 1.0.1 · BlueOak-1.0.0
pacote 19.0.2 · ISC
pacote 20.0.1 · ISC
parse-conflict-json 4.0.0 · ISC
path-key 3.1.1 · MIT
path-scurry 1.11.1 · BlueOak-1.0.0
picomatch 4.0.3 · MIT
picomatch 4.0.5 · MIT
pnpm 11.22.0 · MIT
postcss-selector-parser 7.1.1 · MIT
proc-log 5.0.0 · ISC
proc-log 6.1.0 · ISC
proggy 3.0.0 · ISC
promise-all-reject-late 1.0.1 · ISC
promise-call-limit 3.0.2 · ISC
promise-retry 2.0.1 · MIT
promzard 2.0.0 · ISC
qrcode-terminal 0.12.0 · Apache 2.0
read 4.1.0 · ISC
read-cmd-shim 5.0.0 · ISC
read-package-json-fast 4.0.0 · ISC
retry 0.12.0 · MIT
safer-buffer 2.1.2 · MIT
semver 7.7.4 · ISC
semver 7.8.5 · ISC
shebang-command 2.0.0 · MIT
shebang-regex 3.0.0 · MIT
signal-exit 4.1.0 · ISC
sigstore 3.1.0 · Apache-2.0
smart-buffer 4.2.0 · MIT
socks 2.8.7 · MIT
socks-proxy-agent 8.0.5 · MIT
spdx-correct 3.2.0 · Apache-2.0
spdx-exceptions 2.5.0 · CC-BY-3.0 (no separate licence file found)
spdx-expression-parse 3.0.1 · MIT
spdx-expression-parse 4.0.0 · MIT
spdx-license-ids 3.0.23 · CC0-1.0 (no separate licence file found)
ssri 12.0.0 · ISC
string-width 4.2.3 · MIT
string-width 5.1.2 · MIT
strip-ansi 6.0.1 · MIT
strip-ansi 7.2.0 · MIT
supports-color 9.4.0 · MIT
tar 7.5.11 · BlueOak-1.0.0
tar 7.5.22 · BlueOak-1.0.0 (no separate licence file found)
text-table 0.2.0 · MIT
tiny-relative-date 1.3.0 · MIT
tinyglobby 0.2.15 · MIT
tinyglobby 0.2.17 · MIT
treeverse 3.0.0 · ISC
tuf-js 3.1.0 · MIT
undici 6.28.0 · MIT
unique-filename 4.0.0 · ISC
unique-slug 5.0.0 · ISC
util-deprecate 1.0.2 · MIT
v8-compile-cache 2.4.0 · MIT
validate-npm-package-license 3.0.4 · Apache-2.0
validate-npm-package-name 6.0.2 · ISC
walk-up-path 3.0.1 · ISC
which 2.0.2 · ISC
which 5.0.0 · ISC
which 6.0.1 · ISC
wrap-ansi 7.0.0 · MIT
wrap-ansi 8.1.0 · MIT
write-file-atomic 6.0.0 · ISC
ws 8.21.3 · MIT
yallist 4.0.0 · ISC
yallist 5.0.0 · BlueOak-1.0.0

Python packages in the Selkies environment

The packages keep their notices in the .dist-info directories under
/opt/chariox-selkies/lib/python3.11/site-packages. See also
/usr/share/doc/chariox-selkies for the source and licence information.

aiofiles 25.1.0 · Apache-2.0
aiohappyeyeballs 2.7.1 · PSF-2.0
aiohttp 3.14.3 · Apache-2.0 AND MIT
aiosignal 1.4.0 · Apache 2.0
aitop 0.16.10 · MIT
attrs 26.1.0 · MIT
cffi 2.1.1 · MIT-0
cryptography 50.0.1 · Apache-2.0 OR BSD-3-Clause
dnspython 2.8.0 · ISC
frozenlist 1.8.0 · Apache-2.0
google-crc32c 1.8.0 · see package licence file
idna 3.19 · BSD-3-Clause
ifaddr 0.2.0 · MIT
msgpack 1.2.2 · Apache-2.0
multidict 6.7.1 · Apache License 2.0
nvidia-ml-py 13.610.43 · BSD (no separate licence file found)
pcmflux 2.1.0 · MPL-2.0
pillow 12.3.0 · MIT-CMU
pip 23.0.1 · MIT
pixelflux 2.1.0 · MPL-2.0
prometheus_client 0.26.0 · Apache-2.0 AND BSD-2-Clause
propcache 0.5.2 · Apache-2.0
psutil 6.1.1 · BSD-3-Clause
pulsectl 24.12.0 · MIT
pulsectl-asyncio 1.3.2 · MIT
pyOpenSSL 26.4.0 · Apache License, Version 2.0
pycparser 3.0 · BSD-3-Clause
pyee 13.0.1 · MIT
pylibsrtp 1.0.0 · BSD-3-Clause
selkies 0.0.0.dev0 · MPL-2.0
setuptools 66.1.1 · MIT
typing_extensions 4.16.0 · PSF-2.0
uvloop 0.22.1 · MIT License
watchdog 6.0.0 · Apache-2.0
yarl 1.24.5 · Apache-2.0

Debian packages

Each package has a copyright file at /usr/share/doc/<package>/copyright.
Shared licence texts are in /usr/share/common-licenses.

adduser 3.134
adwaita-icon-theme 43-1
apt 2.6.1
at-spi2-common 2.46.0-5
at-spi2-core 2.46.0-5
base-files 12.4+deb12u15
base-passwd 3.6.1
bash 5.2.15-2+b13
binutils 2.40-2
binutils-common 2.40-2
binutils-x86-64-linux-gnu 2.40-2
bsdutils 1:2.38.1-5+deb12u3
bubblewrap 0.8.0-2+deb12u1
build-essential 12.9
bzip2 1.0.8-5+b1
ca-certificates 20230311+deb12u1
chromium 147.0.7727.137-1~deb12u1
chromium-common 147.0.7727.137-1~deb12u1
chromium-driver 147.0.7727.137-1~deb12u1
chromium-sandbox 147.0.7727.137-1~deb12u1
coreutils 9.1-1
cpp 4:12.2.0-3
cpp-12 12.2.0-14+deb12u1
curl 7.88.1-10+deb12u14
dash 0.5.12-2
dbus 1.14.10-1~deb12u1
dbus-bin 1.14.10-1~deb12u1
dbus-daemon 1.14.10-1~deb12u1
dbus-session-bus-common 1.14.10-1~deb12u1
dbus-system-bus-common 1.14.10-1~deb12u1
dbus-user-session 1.14.10-1~deb12u1
dconf-gsettings-backend 0.40.0-4
dconf-service 0.40.0-4
debconf 1.5.82
debian-archive-keyring 2023.3+deb12u2
debianutils 5.7-0.5~deb12u1
dictionaries-common 1.29.5
diffutils 1:3.8-4
dmsetup 2:1.02.185-2
docutils-common 0.19+dfsg-6
dpkg 1.21.23
dpkg-dev 1.21.23
e2fsprogs 1.47.0-2+b2
emacsen-common 3.0.5
exo-utils 4.18.0-1
findutils 4.9.0-4
fontconfig 2.14.1-4
fontconfig-config 2.14.1-4
fonts-dejavu 2.37-6
fonts-dejavu-core 2.37-6
fonts-dejavu-extra 2.37-6
fonts-liberation 1:1.07.4-11
fonts-noto-cjk 1:20220127+repack1-1
fonts-noto-color-emoji 2.042-0+deb12u1
fonts-urw-base35 20200910-7
g++ 4:12.2.0-3
g++-12 12.2.0-14+deb12u1
gcc 4:12.2.0-3
gcc-12 12.2.0-14+deb12u1
gcc-12-base 12.2.0-14+deb12u1
gh 2.23.0+dfsg1-1
gir1.2-atspi-2.0 2.46.0-5
gir1.2-freedesktop 1.74.0-3
gir1.2-glib-2.0 1.74.0-3
git 1:2.39.5-0+deb12u3
git-man 1:2.39.5-0+deb12u3
gpgv 2.2.40-1.1+deb12u2
grep 3.8-5
gsettings-desktop-schemas 43.0-1
gtk-update-icon-cache 3.24.38-2~deb12u3
gzip 1.12-1
hicolor-icon-theme 0.17-2
hostname 3.23+nmu1
hunspell-en-us 1:2020.12.07-2
ieee-data 20220827.1
init-system-helpers 1.65.2+deb12u1
iso-codes 4.15.0-1
jq 1.6-2.1+deb12u1
keyboard-configuration 1.221
libacl1 2.3.1-3
libaom3 3.6.0-1+deb12u2
libapparmor1 3.0.8-3
libapt-pkg6.0 2.6.1
libarchive13 3.6.2-1+deb12u4
libargon2-1 0~20171227-0.3+deb12u1
libasan8 12.2.0-14+deb12u1
libasound2 1.2.8-1+b1
libasound2-data 1.2.8-1
libasound2-plugins 1.2.7.1-1
libaspell15 0.60.8-4+b1
libass9 1:0.17.1-1
libasyncns0 0.8-6+b3
libatk-adaptor 2.46.0-5
libatk-bridge2.0-0 2.46.0-5
libatk1.0-0 2.46.0-5
libatomic1 12.2.0-14+deb12u1
libatspi2.0-0 2.46.0-5
libattr1 1:2.5.1-4
libaudit-common 1:3.0.9-1
libaudit1 1:3.0.9-1
libavahi-client3 0.8-10+deb12u1
libavahi-common-data 0.8-10+deb12u1
libavahi-common3 0.8-10+deb12u1
libavc1394-0 0.5.4-5
libavcodec59 7:5.1.8-0+deb12u1
libavdevice59 7:5.1.8-0+deb12u1
libavfilter8 7:5.1.8-0+deb12u1
libavformat59 7:5.1.8-0+deb12u1
libavutil57 7:5.1.8-0+deb12u1
libbinutils 2.40-2
libblas3 3.11.0-2
libblkid1 2.38.1-5+deb12u3
libbluray2 1:1.3.4-1
libbrotli1 1.0.9-2+b6
libbs2b0 3.1.0+dfsg-7
libbsd0 0.11.7-2
libbz2-1.0 1.0.8-5+b1
libc-ares2 1.18.1-3
libc-bin 2.36-9+deb12u14
libc-dev-bin 2.36-9+deb12u14
libc6 2.36-9+deb12u14
libc6-dev 2.36-9+deb12u14
libcaca0 0.99.beta20-3
libcairo-gobject2 1.16.0-7
libcairo2 1.16.0-7
libcap-ng0 0.8.3-1+b3
libcap2 1:2.66-4+deb12u3+b1
libcap2-bin 1:2.66-4+deb12u3+b1
libcc1-0 12.2.0-14+deb12u1
libcdio-cdda2 10.2+2.0.1-1
libcdio-paranoia2 10.2+2.0.1-1
libcdio19 2.1.0-4
libchromaprint1 1.5.1-2+b1
libcjson1 1.7.15-1+deb12u4
libcodec2-1.0 1.0.5-1
libcolord2 1.4.6-2.2
libcom-err2 1.47.0-2+b2
libcrypt-dev 1:4.4.33-2
libcrypt1 1:4.4.33-2
libcryptsetup12 2:2.6.1-4~deb12u2
libctf-nobfd0 2.40-2
libctf0 2.40-2
libcups2 2.4.2-3+deb12u9
libcurl3-gnutls 7.88.1-10+deb12u14
libcurl4 7.88.1-10+deb12u14
libdatrie1 0.2.13-2+b1
libdav1d6 1.0.0-2+deb12u1
libdb5.3 5.3.28+dfsg2-1
libdbus-1-3 1.14.10-1~deb12u1
libdbus-1-dev 1.14.10-1~deb12u1
libdc1394-25 2.2.6-4
libdconf1 0.40.0-4
libde265-0 1.0.11-1+deb12u2
libdebconfclient0 0.270
libdecor-0-0 0.1.1-2
libdeflate0 1.14-1
libdevmapper1.02.1 2:1.02.185-2
libdouble-conversion3 3.2.1-1
libdpkg-perl 1.21.23
libdrm-amdgpu1 2.4.114-1+b1
libdrm-common 2.4.114-1
libdrm-intel1 2.4.114-1+b1
libdrm-nouveau2 2.4.114-1+b1
libdrm-radeon1 2.4.114-1+b1
libdrm2 2.4.114-1+b1
libdw1 0.188-2.1
libedit2 3.1-20221030-2
libegl-mesa0 22.3.6-1+deb12u1
libegl1 1.6.0-1
libelf1 0.188-2.1
libenchant-2-2 2.3.3-2
libepoxy0 1.5.10-1
liberror-perl 0.17029-2
libexo-2-0 4.18.0-1
libexo-common 4.18.0-1
libexpat1 2.5.0-1+deb12u2
libext2fs2 1.47.0-2+b2
libfdisk1 2.38.1-5+deb12u3
libffi8 3.4.4-1
libfftw3-single3 3.3.10-1
libflac12 1.4.2+ds-2
libflite1 2.2-5
libfontconfig1 2.14.1-4
libfontenc1 1:1.1.4-1
libfreetype6 2.12.1+dfsg-5+deb12u4
libfribidi0 1.0.8-2.1
libgbm1 22.3.6-1+deb12u1
libgcc-12-dev 12.2.0-14+deb12u1
libgcc-s1 12.2.0-14+deb12u1
libgcrypt20 1.10.1-3+deb12u1
libgdbm-compat4 1.23-3
libgdbm6 1.23-3
libgdk-pixbuf-2.0-0 2.42.10+dfsg-1+deb12u4
libgdk-pixbuf2.0-common 2.42.10+dfsg-1+deb12u4
libgfortran5 12.2.0-14+deb12u1
libgif7 5.2.1-2.5
libgirepository-1.0-1 1.74.0-3
libgl1 1.6.0-1
libgl1-mesa-dri 22.3.6-1+deb12u1
libglapi-mesa 22.3.6-1+deb12u1
libglib2.0-0 2.74.6-2+deb12u9
libglvnd0 1.6.0-1
libglx-mesa0 22.3.6-1+deb12u1
libglx0 1.6.0-1
libgme0 0.6.3-6
libgmp10 2:6.2.1+dfsg1-1.1
libgnutls30 3.7.9-2+deb12u7
libgomp1 12.2.0-14+deb12u1
libgpg-error0 1.46-1
libgprofng0 2.40-2
libgraphite2-3 1.3.14-1
libgs-common 10.0.0~dfsg-11+deb12u8
libgs10 10.0.0~dfsg-11+deb12u8
libgs10-common 10.0.0~dfsg-11+deb12u8
libgsm1 1.0.22-1
libgspell-1-2 1.12.0-1+b2
libgspell-1-common 1.12.0-1
libgssapi-krb5-2 1.20.1-2+deb12u4
libgstreamer-plugins-base1.0-0 1.22.0-3+deb12u6
libgstreamer1.0-0 1.22.0-2+deb12u1
libgtk-3-0 3.24.38-2~deb12u3
libgtk-3-common 3.24.38-2~deb12u3
libgtksourceview-4-0 4.8.4-4
libgtksourceview-4-common 4.8.4-4
libharfbuzz-subset0 6.0.0+dfsg-3
libharfbuzz0b 6.0.0+dfsg-3
libheif1 1.15.1-1+deb12u1
libhogweed6 3.8.1-2
libhunspell-1.7-0 1.7.1-1
libhwy1 1.0.3-3+deb12u1
libice6 2:1.0.10-1
libicu72 72.1-3+deb12u1
libid3tag0 0.15.1b-14
libidn12 1.41-1
libidn2-0 2.3.3-1+b1
libiec61883-0 1.2.0-6+b1
libijs-0.35 0.35-15
libimagequant0 2.17.0-1
libimlib2 1.10.0-4+deb12u1
libip4tc2 1.8.9-2
libisl23 0.25-1.1
libitm1 12.2.0-14+deb12u1
libjack-jackd2-0 1.9.21~dfsg-3
libjansson4 2.14-2
libjbig0 2.1-6.1
libjbig2dec0 0.19-3
libjpeg62-turbo 1:2.1.5-2
libjq1 1.6-2.1+deb12u1
libjson-c5 0.16-2
libjxl0.7 0.7.0-10+deb12u1
libk5crypto3 1.20.1-2+deb12u4
libkeyutils1 1.6.3-2
libkmod2 30+20221128-1
libkrb5-3 1.20.1-2+deb12u4
libkrb5support0 1.20.1-2+deb12u4
liblapack3 3.11.0-2
liblcms2-2 2.14-2+deb12u1
libldap-2.5-0 2.5.13+dfsg-5
liblept5 1.82.0-3+b3
liblerc4 4.0.0+ds-2
liblilv-0-0 0.24.14-1
libllvm15 1:15.0.6-4+b1
liblocale-gettext-perl 1.07-5
liblsan0 12.2.0-14+deb12u1
libltdl7 2.4.7-7~deb12u1
liblz4-1 1.9.4-1
liblzma5 5.4.1-1+deb12u1
liblzo2-2 2.10-2
libmbedcrypto7 2.28.3-1
libmd0 1.0.4-2
libmfx1 22.5.4-1
libminizip1 1.1-8+deb12u1
libmount1 2.38.1-5+deb12u3
libmousepad0 0.5.10-2
libmp3lame0 3.100-6
libmpc3 1.3.1-1
libmpfr6 4.2.0-1
libmpg123-0 1.31.2-1+deb12u1
libmysofa1 1.3.1~dfsg0-1
libncursesw6 6.4-4
libnettle8 3.8.1-2
libnghttp2-14 1.52.0-1+deb12u2
libnode108 18.20.4+dfsg-1~deb12u1
libnorm1 1.5.9+dfsg-2
libnsl-dev 1.3.0-2
libnsl2 1.3.0-2
libnspr4 2:4.35-1
libnss3 2:3.87.1-1+deb12u2
libnuma1 2.0.16-1
libobrender32v5 3.6.1-10
libobt2v5 3.6.1-10
libogg0 1.3.5-3
libonig5 6.9.8-1
libopenal-data 1:1.19.1-2
libopenal1 1:1.19.1-2
libopenh264-7 2.3.1+dfsg-3+deb12u2
libopenjp2-7 2.5.0-2+deb12u2
libopenmpt0 0.6.9-1
libopus0 1.3.1-3
liborc-0.4-0 1:0.4.33-2
libp11-kit0 0.24.1-2
libpam-modules 1.5.2-6+deb12u2
libpam-modules-bin 1.5.2-6+deb12u2
libpam-runtime 1.5.2-6+deb12u2
libpam-systemd 252.39-1~deb12u2
libpam0g 1.5.2-6+deb12u2
libpango-1.0-0 1.50.12+ds-1
libpangocairo-1.0-0 1.50.12+ds-1
libpangoft2-1.0-0 1.50.12+ds-1
libpangoxft-1.0-0 1.50.12+ds-1
libpaper1 1.1.29
libpciaccess0 0.17-2
libpcre2-8-0 10.42-1
libperl5.36 5.36.0-7+deb12u3
libpgm-5.3-0 5.3.128~dfsg-2
libpixman-1-0 0.42.2-1
libpkgconf3 1.8.1-1
libplacebo208 4.208.0-3
libpng16-16 1.6.39-2+deb12u5
libpocketsphinx3 0.8+5prealpha+1-15
libpostproc56 7:5.1.8-0+deb12u1
libproc2-0 2:4.0.2-3
libprotobuf32 3.21.12-3
libprotoc32 3.21.12-3
libpsl5 0.21.2-1
libpulse0 16.1+dfsg1-2+b1
libpulsedsp 16.1+dfsg1-2+b1
libpython3-stdlib 3.11.2-1+b1
libpython3.11-minimal 3.11.2-6+deb12u7
libpython3.11-stdlib 3.11.2-6+deb12u7
libquadmath0 12.2.0-14+deb12u1
librabbitmq4 0.11.0-1+deb12u1
libraqm0 0.7.0-4.1
librav1e0 0.5.1-6
libraw1394-11 2.1.2-2
libreadline8 8.2-1.3
librist4 0.2.7+dfsg-1
librsvg2-2 2.54.7+dfsg-1~deb12u1
librtmp1 2.4+20151223.gitfa8646d.1-2+b2
librubberband2 3.1.2+dfsg0-1
libsamplerate0 0.2.2-3
libsasl2-2 2.1.28+dfsg-10
libsasl2-modules-db 2.1.28+dfsg-10
libsdl2-2.0-0 2.26.5+dfsg-1
libseccomp-dev 2.5.4-1+deb12u1
libseccomp2 2.5.4-1+deb12u1
libselinux1 3.4-1+b6
libsemanage-common 3.4-1
libsemanage2 3.4-1+b5
libsensors-config 1:3.6.0-7.1
libsensors5 1:3.6.0-7.1
libsepol2 3.4-2.1
libserd-0-0 0.30.16-1
libshine3 3.1.1-2
libslang2 2.3.3-3
libsm6 2:1.2.3-1
libsmartcols1 2.38.1-5+deb12u3
libsnappy1v5 1.1.9-3
libsndfile1 1.2.0-1+deb12u1
libsndio7.0 1.9.0-0.3+b2
libsodium23 1.0.18-1+deb12u1
libsord-0-0 0.16.14+git221008-1
libsoxr0 0.1.3-4
libspectre1 0.2.12-1
libspeex1 1.2.1-2
libspeexdsp1 1.2.1-1
libsphinxbase3 0.8+5prealpha+1-16
libsqlite3-0 3.40.1-2+deb12u2
libsratom-0-0 0.6.14-1
libsrt1.5-gnutls 1.5.1-1+deb12u1
libss2 1.47.0-2+b2
libssh-gcrypt-4 0.10.6-0+deb12u2
libssh2-1 1.10.0-3+b1
libssl-dev 3.0.20-1~deb12u1
libssl3 3.0.20-1~deb12u1
libstartup-notification0 0.12-6+b1
libstdc++-12-dev 12.2.0-14+deb12u1
libstdc++6 12.2.0-14+deb12u1
libsvtav1enc1 1.4.1+dfsg-1
libswresample4 7:5.1.8-0+deb12u1
libswscale6 7:5.1.8-0+deb12u1
libsystemd-shared 252.39-1~deb12u2
libsystemd0 252.39-1~deb12u2
libtasn1-6 4.19.0-2+deb12u1
libtcl8.6 8.6.13+dfsg-2
libtdb1 1.4.8-2
libtesseract5 5.3.0-2
libtext-iconv-perl 1.7-8
libthai-data 0.1.29-1
libthai0 0.1.29-1
libtheora0 1.1.1+dfsg.1-16.1+deb12u1
libtiff6 4.5.0-6+deb12u4
libtinfo6 6.4-4
libtirpc-common 1.3.3+ds-1
libtirpc-dev 1.3.3+ds-1
libtirpc3 1.3.3+ds-1
libtk8.6 8.6.13-2
libtsan2 12.2.0-14+deb12u1
libtwolame0 0.4.0-2
libubsan1 12.2.0-14+deb12u1
libudev1 252.39-1~deb12u2
libudfread0 1.1.2-1
libunistring2 1.0-2
libunwind8 1.6.2-3
libusb-1.0-0 2:1.0.26-1
libutempter0 1.2.1-3
libuuid1 2.38.1-5+deb12u3
libuv1 1.44.2-1+deb12u1
libva-drm2 2.17.0-1
libva-x11-2 2.17.0-1
libva2 2.17.0-1
libvdpau1 1.5-2
libvidstab1.1 1.1.0-2+b1
libvncclient1 0.9.14+dfsg-1+deb12u1
libvncserver1 0.9.14+dfsg-1+deb12u1
libvorbis0a 1.3.7-1
libvorbisenc2 1.3.7-1
libvorbisfile3 1.3.7-1
libvpx7 1.12.0-1+deb12u5
libvte-2.91-0 0.70.6-2~deb12u1
libvte-2.91-common 0.70.6-2~deb12u1
libvulkan1 1.3.239.0-1
libwayland-client0 1.21.0-1
libwayland-cursor0 1.21.0-1
libwayland-egl1 1.21.0-1
libwayland-server0 1.21.0-1
libwebp7 1.2.4-0.2+deb12u1
libwebpdemux2 1.2.4-0.2+deb12u1
libwebpmux3 1.2.4-0.2+deb12u1
libwebrtc-audio-processing1 0.3-1+b1
libwrap0 7.6.q-32
libx11-6 2:1.8.4-2+deb12u2
libx11-data 2:1.8.4-2+deb12u2
libx11-xcb1 2:1.8.4-2+deb12u2
libx264-164 2:0.164.3095+gitbaee400-3
libx265-199 3.5-2+b1
libxau6 1:1.0.9-1
libxaw7 2:1.0.14-1
libxcb-dri2-0 1.15-1
libxcb-dri3-0 1.15-1
libxcb-glx0 1.15-1
libxcb-present0 1.15-1
libxcb-randr0 1.15-1
libxcb-render0 1.15-1
libxcb-shape0 1.15-1
libxcb-shm0 1.15-1
libxcb-sync1 1.15-1
libxcb-util1 0.4.0-1+b1
libxcb-xfixes0 1.15-1
libxcb1 1.15-1
libxcomposite1 1:0.4.5-1
libxcursor1 1:1.2.1-1
libxcvt0 0.1.2-1
libxdamage1 1:1.1.6-1
libxdmcp6 1:1.1.2-3
libxdo3 1:3.20160805.1-5
libxext6 2:1.3.4-1+b1
libxfce4ui-2-0 4.18.2-2
libxfce4ui-common 4.18.2-2
libxfce4util-common 4.18.1-2
libxfce4util7 4.18.1-2
libxfconf-0-3 4.18.0-2
libxfixes3 1:6.0.0-2
libxfont2 1:2.0.6-1
libxft2 2.3.6-1
libxi6 2:1.8-1+b1
libxinerama1 2:1.1.4-3
libxkbcommon0 1.5.0-1
libxkbfile1 1:1.1.0-1
libxml2 2.9.14+dfsg-1.3~deb12u5
libxmu6 2:1.1.3-3
libxmuu1 2:1.1.3-3
libxnvctrl0 525.85.05-3~deb12u1
libxpm4 1:3.5.12-1.1+deb12u1
libxrandr2 2:1.5.2-2+b1
libxrender1 1:0.9.10-1.1
libxshmfence1 1.3-1
libxss1 1:1.2.3-1
libxt6 1:1.2.1-1.1
libxtst6 2:1.2.3-1.1
libxv1 2:1.0.11-1.1
libxvidcore4 2:1.3.7-1
libxxf86dga1 2:1.1.5-1
libxxf86vm1 1:1.1.4-1+b2
libxxhash0 0.8.1-1
libyaml-0-2 0.2.5-1
libz3-4 4.8.12-3.1
libzimg2 3.0.4+ds1-1
libzmq5 4.3.4-6
libzstd1 1.5.4+dfsg2-5
libzvbi-common 0.2.41-1+deb12u1
libzvbi0 0.2.41-1+deb12u1
linux-libc-dev 6.1.170-3
login 1:4.13+dfsg1-1+deb12u2
logsave 1.47.0-2+b2
lsof 4.95.0-1
mailcap 3.70+nmu1
make 4.3-4.1
mawk 1.3.4.20200120-3.1
media-types 10.0.0
mime-support 3.66
mount 2.38.1-5+deb12u3
mousepad 0.5.10-2
ncurses-base 6.4-4
ncurses-bin 6.4-4
net-tools 2.10-0.1+deb12u2
node-acorn 8.8.1+ds+~cs25.17.7-2
node-busboy 1.6.0+~cs2.6.0-2
node-cjs-module-lexer 1.2.2+dfsg-5
node-undici 5.15.0+dfsg1+~cs20.10.9.3-1+deb12u4
node-xtend 4.0.2-3
nodejs 18.20.4+dfsg-1~deb12u1
novnc 1:1.3.0-1
ocl-icd-libopencl1 2.3.1-1
openbox 3.6.1-10
openssl 3.0.20-1~deb12u1
passwd 1:4.13+dfsg1-1+deb12u2
patch 2.7.6-7
perl 5.36.0-7+deb12u3
perl-base 5.36.0-7+deb12u3
perl-modules-5.36 5.36.0-7+deb12u3
pkg-config 1.8.1-1
pkgconf 1.8.1-1
pkgconf-bin 1.8.1-1
poppler-data 0.4.12-1
procps 2:4.0.2-3
protobuf-compiler 3.21.12-3
pulseaudio 16.1+dfsg1-2+b1
pulseaudio-utils 16.1+dfsg1-2+b1
python3 3.11.2-1+b1
python3-av 10.0.0-1+b1
python3-cairo 1.20.1-5+b1
python3-certifi 2022.9.24-1
python3-cffi-backend 1.15.1-5+b1
python3-chardet 5.1.0+dfsg-2
python3-charset-normalizer 3.0.1-2
python3-cryptography 38.0.4-3+deb12u1
python3-dateutil 2.8.2-2
python3-debtcollector 2.5.0-2
python3-deprecated 1.2.13-3
python3-distutils 3.11.2-3
python3-docutils 0.19+dfsg-6
python3-gi 3.42.2-3+b1
python3-idna 3.3-1+deb12u1
python3-importlib-metadata 4.12.0-1
python3-iso8601 1.0.2-1
python3-jwcrypto 1.1.0-1+deb12u1
python3-lib2to3 3.11.2-3
python3-minimal 3.11.2-1+b1
python3-more-itertools 8.10.0-2
python3-msgpack 1.0.3-2+b1
python3-netaddr 0.8.0-2
python3-netifaces 0.11.0-2+b1
python3-novnc 1:1.3.0-1
python3-numpy 1:1.24.2-1+deb12u1
python3-oslo.config 1:9.0.0-3
python3-oslo.context 5.0.0-2
python3-oslo.i18n 5.1.0-3
python3-oslo.log 5.0.1-1
python3-oslo.serialization 5.0.0-2
python3-oslo.utils 6.0.1-2
python3-packaging 23.0-1
python3-pbr 5.10.0-2
python3-pil 9.4.0-1.1+deb12u1
python3-pip-whl 23.0.1+dfsg-1
python3-pkg-resources 66.1.1-1+deb12u2
python3-pyatspi 2.46.0-2
python3-pyinotify 0.9.6-2
python3-pyparsing 3.0.9-1
python3-requests 2.28.1+dfsg-1
python3-rfc3986 1.5.0-2
python3-roman 3.3-3
python3-setuptools 66.1.1-1+deb12u2
python3-setuptools-whl 66.1.1-1+deb12u2
python3-six 1.16.0-4
python3-stevedore 4.0.2-2
python3-tz 2022.7.1-4
python3-urllib3 1.26.12-1+deb12u3
python3-venv 3.11.2-1+b1
python3-websockify 0.10.0+dfsg1-4+b1
python3-wrapt 1.14.1-2+b2
python3-xlib 0.33-2
python3-yaml 6.0-3+b2
python3-zipp 1.0.0-6+deb12u1
python3.11 3.11.2-6+deb12u7
python3.11-minimal 3.11.2-6+deb12u7
python3.11-venv 3.11.2-6+deb12u7
readline-common 8.2-1.3
rpcsvc-proto 1.4.3-1
screen 4.9.0-4
scrot 1.8.1-1
sed 4.9-1+deb12u1
sensible-utils 0.0.17+nmu1
sgml-base 1.31
shared-mime-info 2.2-1
socat 1.7.4.4-2
systemd 252.39-1~deb12u2
systemd-sysv 252.39-1~deb12u2
sysvinit-utils 3.06-4
tar 1.34+dfsg-1.2+deb12u1
tcl 8.6.13
tcl8.6 8.6.13+dfsg-2
tesseract-ocr 5.3.0-2
tesseract-ocr-deu 1:4.1.0-2
tesseract-ocr-eng 1:4.1.0-2
tesseract-ocr-osd 1:4.1.0-2
tint2 17.0.1-1
tk 8.6.13
tk8.6 8.6.13-2
tzdata 2026b-0+deb12u1
ucf 3.0043+nmu1+deb12u1
udev 252.39-1~deb12u2
unzip 6.0-28
usr-is-merged 37~deb12u1
util-linux 2.38.1-5+deb12u3
util-linux-extra 2.38.1-5+deb12u3
websockify 0.10.0+dfsg1-4+b1
x11-common 1:7.7+23
x11-utils 7.7+5
x11-xkb-utils 7.7+7
x11-xserver-utils 7.7+9+b1
x11vnc 0.9.16-9
xbitmaps 1.1.1-2.2
xclip 0.13-2
xcvt 0.1.2-1
xdg-utils 1.1.3-4.1
xdotool 1:3.20160805.1-5
xfce4-terminal 1.0.4-1
xfconf 4.18.0-2
xfonts-encodings 1:1.0.4-2.2
xfonts-utils 1:7.7+6
xkb-data 2.35.1-1
xml-core 0.18+nmu1
xserver-common 2:21.1.7-3+deb12u12
xserver-xorg-core 2:21.1.7-3+deb12u12
xserver-xorg-video-dummy 1:0.4.0-1
xterm 379-1
xvfb 2:21.1.7-3+deb12u12
xz-utils 5.4.1-1
zlib1g 1:1.2.13.dfsg-1
zstd 1.5.4+dfsg2-5

#!/usr/bin/python3 -I
# SPDX-FileCopyrightText: Chariox contributors
# SPDX-License-Identifier: AGPL-3.0-only
"""Update an already provisioned OnePlus from a trusted, unpacked phone image."""
import argparse
import ast
import contextlib
import fcntl
import hashlib
import os
from pathlib import Path
import pwd
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, replace


KIOSK_MODULES = ("kiosk_bootstrap.py", "kiosk_proximity.py", "kiosk_screen.py", "kiosk_toplevel.py", "kiosk_wifi.py")
KIOSK_SQUEEKBOARD_LAYOUTS = ("us.yaml", "email/us.yaml")
BROWSER_DESKTOP_TOOLS = (
    ("Xvfb", "xvfb"),
    ("openbox", "openbox"),
    ("dbus-daemon", "dbus-daemon"),
    ("setxkbmap", "x11-xkb-utils"),
    ("bwrap", "bubblewrap"),
)


def warn_missing_browser_desktop_tools(*, which=None, stream=None):
    """Warn clearly (read-only) if any private browser desktop tool from o#2337 is missing."""
    if which is None:
        search_path = os.environ.get("PATH") or "/usr/local/bin:/usr/bin:/bin"
        lookup = lambda cmd: shutil.which(cmd, path=search_path)
    else:
        lookup = which
    missing = [(cmd, pkg) for cmd, pkg in BROWSER_DESKTOP_TOOLS if not lookup(cmd)]
    if not missing:
        return missing
    out = sys.stderr if stream is None else stream
    cmds = ", ".join(cmd for cmd, _ in missing)
    pkgs = " ".join(dict.fromkeys(pkg for _, pkg in missing))
    print(
        f"WARNING: missing private browser desktop tools ({cmds}); "
        f"install them with: apt-get install -y --no-install-recommends {pkgs}",
        file=out,
    )
    return missing


def warn_missing_sensor_daemon(*, has_sdsp=None, which=None, stream=None):
    """Warn clearly (read-only) on SDM845/SDSP devices if hexagonrpcd is not installed."""
    sdsp = Path("/dev/fastrpc-sdsp").exists() if has_sdsp is None else bool(has_sdsp)
    if not sdsp:
        return False
    if which is None:
        search_path = os.environ.get("PATH") or "/usr/local/bin:/usr/bin:/bin"
        lookup = lambda cmd: shutil.which(cmd, path=search_path)
    else:
        lookup = which
    if lookup("hexagonrpcd"):
        return False
    out = sys.stderr if stream is None else stream
    print(
        "WARNING: /dev/fastrpc-sdsp is present but hexagonrpcd is missing; "
        "in-call proximity blanking requires: apt-get install -y --no-install-recommends hexagonrpcd",
        file=out,
    )
    return True


@dataclass(frozen=True)
class File:
    source: str
    path: Path
    service: str | None
    mode: int = 0o644
    user: bool = False
    substitutions: tuple[tuple[bytes, bytes], ...] = ()


def release_files(user, home, root, *, kiosk, bundle):
    lib = root / "usr/local/libexec/chariox"
    units = root / "etc/systemd/system"
    local = home / ".local"
    user_units = home / ".config/systemd/user"
    files = []
    for name in ("chariox-timezone", "chariox-sim-provision"):
        files.append(File("network/" + name, lib / name, name, 0o755))
        files.append(File(f"network/{name}.service", units / f"{name}.service", name))
    link_watch = "network/chariox-link-watch"
    if (bundle / link_watch).is_file() or (bundle / (link_watch + ".service")).is_file():
        files.append(File(link_watch, lib / "chariox-link-watch", "chariox-link-watch", 0o755))
        files.append(File(link_watch + ".service", units / "chariox-link-watch.service", "chariox-link-watch"))
    failsafe = "network/chariox-cellular-failsafe"
    if (units / "chariox-cellular-failsafe.service").exists() and (
        (bundle / failsafe).is_file() or (bundle / (failsafe + ".service")).is_file()
    ):
        files.append(File(failsafe, lib / "chariox-cellular-failsafe", "chariox-cellular-failsafe", 0o755))
        files.append(File(failsafe + ".service", units / "chariox-cellular-failsafe.service", "chariox-cellular-failsafe"))
    stream = "audio/chariox-voice-stream"
    if (bundle / stream).is_file() or (bundle / (stream + ".conf")).is_file():
        files.append(File(stream, lib / "chariox-voice-stream", "q6voiced", 0o755))
        files.append(File(stream + ".conf", units / "q6voiced.service.d/chariox.conf", "q6voiced",
                          substitutions=((b"@KIOSK_USER@", user.encode()),)))
    touch_boost = "power/chariox-touch-boost"
    if (bundle / touch_boost).is_file() or (bundle / (touch_boost + ".service")).is_file():
        files.append(File(touch_boost, lib / "chariox-touch-boost", "chariox-touch-boost", 0o755))
        files.append(File(touch_boost + ".service", units / "chariox-touch-boost.service", "chariox-touch-boost"))
    charger_sources = (
        ("power/chariox-charger", lib / "chariox-charger", 0o755),
        ("power/chariox-charger-generator", root / "etc/systemd/system-generators/chariox-charger-generator", 0o755),
        ("power/chariox-charger.service", units / "chariox-charger.service", 0o644),
        ("power/chariox-charger.target", units / "chariox-charger.target", 0o644),
    )
    if any((bundle / src).is_file() for src, _, _ in charger_sources):
        for src, dest, mode in charger_sources:
            # Boot-only offline charging target/generator: install and daemon-reload without
            # enabling or starting chariox-charger.service during normal phone operation.
            files.append(File(src, dest, None, mode))
    ssc_prox = "sensors/chariox-ssc-proximity"
    ssc_dbus = "sensors/50-chariox-ssc-proximity.conf"
    if (bundle / ssc_prox).is_file() or (bundle / (ssc_prox + ".service")).is_file() or (bundle / ssc_dbus).is_file():
        files.append(File(ssc_prox, lib / "chariox-ssc-proximity", "chariox-ssc-proximity", 0o755))
        files.append(File(ssc_prox + ".service", units / "chariox-ssc-proximity.service", "chariox-ssc-proximity"))
        files.append(File(ssc_dbus, root / "etc/dbus-1/system.d/50-chariox-ssc-proximity.conf", "chariox-ssc-proximity"))
    for name in ("chariox-ringd", "chariox-volume-osd"):
        files.append(File("audio/" + name, lib / name, "chariox-ringd", 0o755))
    files.append(File("audio/chariox-ringd.service", root / "etc/systemd/user/chariox-ringd.service", "chariox-ringd"))
    wp_mic = "audio/51-oneplus6-mic-quantum.conf"
    if (bundle / wp_mic).is_file():
        files.append(File(wp_mic, root / "etc/wireplumber/wireplumber.conf.d/51-oneplus6-mic-quantum.conf", "chariox-ringd"))
    files.append(File("udev/70-chariox-volume-keys.rules", root / "etc/udev/rules.d/70-chariox-volume-keys.rules", "chariox-ringd"))
    if kiosk:
        for name in ("chariox-kiosk", "chariox-vt-guard"):
            files.append(File(f"lockdown/{name}.service", units / f"{name}.service", name,
                              substitutions=((b"@KIOSK_USER@", user.encode()),) if name == "chariox-kiosk" else ()))
        for name in ("kiosk-start", "kiosk-session", "kiosk-osk-gate", "vt-guard"):
            service = "chariox-vt-guard" if name == "vt-guard" else "chariox-kiosk"
            files.append(File("lockdown/" + name, lib / name, service, 0o755))
        for name in KIOSK_MODULES:
            if (bundle / "lockdown" / name).is_file():
                files.append(File("lockdown/" + name, lib / name, "chariox-kiosk"))
        if any((bundle / "lockdown/squeekboard" / rel).is_file() for rel in KIOSK_SQUEEKBOARD_LAYOUTS):
            for rel in KIOSK_SQUEEKBOARD_LAYOUTS:
                files.append(File("lockdown/squeekboard/" + rel,
                                  root / "usr/local/share/chariox/squeekboard/keyboards" / rel, "chariox-kiosk"))
        files.append(File("lockdown/cx-monogram.png", root / "etc/chariox/cx-monogram.png", "chariox-kiosk"))
        headless = units / "chariox-kiosk.service.d/headless.conf"
        if headless.exists():
            files.append(File("lockdown/chariox-kiosk-headless.conf", headless, "chariox-kiosk"))
    else:
        # Keep the app URL selected at provisioning. The app service uses the grid entry's Exec line.
        desktop = root / "usr/share/applications/chariox.desktop"
        address = re.search(rb"^Exec=.*? --app=(\S+)", desktop.read_bytes(), re.MULTILINE)
        if not address:
            raise ValueError(f"Cannot determine the phone's configured app address from {desktop}")
        files.append(File("app/chariox.desktop", desktop, "chariox-app",
                          substitutions=((b"@APP_URL@", address[1]), (b"@APP_HOME@", bytes(home)))))
        files.append(File("app/chariox-app.service", user_units / "chariox-app.service", "chariox-app", user=True))
    for name in ("chariox", "chariox-cli", "chariox-app-node-worker", "chariox-app-wasm-worker", "chariox-kernel"):
        mode = 0o555 if name.endswith("-worker") else 0o755
        files.append(File("bin/" + name, local / "bin" / name, "chariox-kernel", mode, True))
    for name in ("libavcodec.so.61", "libavutil.so.59", "COPYING.LGPLv2.1", "FFMPEG-NOTICE.txt"):
        source = "lib/chariox/display-codecs/" + name
        files.append(File(source, local / source, "chariox-kernel", user=True))
    if (bundle / "devices/oneplus6.json").is_file():
        # The device pack manifest the kernel reads at start (device service v1).
        files.append(File("devices/oneplus6.json", root / "usr/lib/chariox/devices/oneplus6.json", "chariox-kernel"))
    files.append(File("local-linux/start-kernel.sh", local / "lib/chariox/start-kernel.sh", "chariox-kernel", 0o755, True))
    files.append(File("local-linux/chariox-kernel.service", user_units / "chariox-kernel.service", "chariox-kernel", user=True))
    return files


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def verify_kiosk_imports(bundle, required):
    # Parse the verified launcher without executing it. Python and PyGObject come from the OS.
    launcher = "lockdown/kiosk-start"
    if launcher not in required:
        return
    imports = set()
    for statement in ast.walk(ast.parse((bundle / launcher).read_bytes(), filename=launcher)):
        if isinstance(statement, ast.Import):
            imports.update(alias.name for alias in statement.names)
        elif isinstance(statement, ast.ImportFrom) and statement.module:
            imports.add(statement.module)
    modules = {name.split(".")[0] for name in imports} - sys.stdlib_module_names - {"gi"}
    missing = {f"lockdown/{name}.py" for name in modules} - required
    if missing:
        raise ValueError(f"Missing kiosk imports in application update: {sorted(missing)}")


def verify_bundle(bundle, items):
    sums = {}
    for line in (bundle / "SHA256SUMS").read_text().splitlines():
        value, sep, path = line.partition("  ")
        if not sep or path in sums or not re.fullmatch("[a-f0-9]{64}", value):
            raise ValueError("Invalid bundle checksums")
        sums[path] = value
    required = {item.source for item in items}
    if not required <= sums.keys():
        raise ValueError(f"Missing application files: {sorted(required - sums.keys())}")
    # Reject future runtime payloads until the update knows where to install them.
    known = required | {"app/chariox-app.service", "lockdown/chariox-kiosk.service",
                        "lockdown/chariox-vt-guard.service", "lockdown/kiosk-start",
                        "lockdown/kiosk-session", "lockdown/kiosk-osk-gate", "lockdown/vt-guard"}
    image_only = {
        "lockdown/chariox-kiosk-headless.conf", "lockdown/chariox-kiosk.pam", "lockdown/chromium-policy.json",
        "lockdown/dconf-keyboard", "lockdown/dconf-keyboard.locks", "lockdown/logind-lockdown.conf",
        "lockdown/phoc.ini", "lockdown/plymouth/chariox.plymouth", "lockdown/plymouth/chariox.script",
        "lockdown/sign-in-hosts", "lockdown/sshd-dev.conf", "network/install-sim-provision.sh",
        "network/install-timezone.sh", "network/install-link-watch.sh", "network/install-mobile-data.sh",
        "network/install-cellular-failsafe.sh", "network/chariox-cellular-failsafe",
        "network/chariox-cellular-failsafe.service",
        "network/install-resolver-fallback.sh", "network/chariox-resolver-fallback.conf",
        "network/nm-connectivity.conf", "network/nm-connectivity.sh",
        "network/nm-wifi-5ghz.conf", "network/nm-wifi-5ghz.sh",
        "network/install-usb-fallback.sh",
        "local-linux/install-user.sh", "local-linux/chariox-app-bwrap.apparmor", "app/chariox.desktop",
    }
    image_only.update({
        "BUILD_INFO", "provision-phone.sh", "lockdown.sh", "autologin.sh", "phone_update.py",
        "call-audio/call-audio-modules.sh", "lib/chariox/call-audio/SHA256SUMS", "lib/chariox/call-audio/MANIFEST",
        "polkit/50-chariox-device.rules", "ucm2/OnePlus/enchilada/VoiceCall.conf",
        "camera/camera-access.sh", "power/install-touch-boost.sh", "power/install-charger-mode.sh",
        "sensors/install-ssc-proximity.sh",
    })
    known.add("lockdown/cx-monogram.png")
    known.update("lockdown/" + name for name in KIOSK_MODULES)
    known.update("lockdown/squeekboard/" + rel for rel in KIOSK_SQUEEKBOARD_LAYOUTS)
    expected = {name: sums[name] for name in required}
    for path in bundle.rglob("*"):
        name = path.relative_to(bundle).as_posix()
        if path.is_symlink():
            raise ValueError(f"Unexpected link: {name}")
        if path.is_dir() or name == "SHA256SUMS":
            continue
        if name not in known and name not in image_only and not re.fullmatch(r"lib/chariox/call-audio/[^/]+\.ko", name):
            raise ValueError(f"Unmapped application file: {name}")
        if not path.is_file() or digest(path) != sums.pop(name, None):
            raise ValueError(f"Unverified image file: {name}")
    if sums:
        raise ValueError(f"Missing image files: {sorted(sums)}")
    verify_kiosk_imports(bundle, required)
    return expected


@contextlib.contextmanager
def as_owner(owner):
    # All access below the user's home, including staging and rollback, must be unprivileged.
    if owner is None:
        yield
        return
    groups = os.getgroups()
    try:
        os.setgroups([])
        os.setegid(owner.pw_gid)
        os.seteuid(owner.pw_uid)
        yield
    finally:
        os.seteuid(0)
        os.setegid(0)
        os.setgroups(groups)


def matches(item, expected):
    info = item.path.lstat()
    if not stat.S_ISREG(info.st_mode):
        raise ValueError(f"Expected a regular file at {item.path}")
    return info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) == item.mode and digest(item.path) == expected


def stage(bundle, item, owner, checksum):
    with (bundle / item.source).open("rb") as src, as_owner(owner):
        dest = item.path
        dest.parent.mkdir(parents=True, exist_ok=True)
        tmp = Path(tempfile.mkdtemp(prefix=".phone-update-", dir=dest.parent))
        try:
            new = tmp / "new"
            with new.open("xb") as out:
                if item.substitutions:
                    raw = src.read()
                    if hashlib.sha256(raw).hexdigest() != checksum:
                        raise ValueError(f"Invalid template: {item.source}")
                    rendered = raw
                    for marker, value in item.substitutions:
                        if marker not in rendered:
                            raise ValueError(f"Missing template field in {item.source}")
                        rendered = rendered.replace(marker, value)
                    out.write(rendered)
                    checksum = hashlib.sha256(rendered).hexdigest()
                else:
                    shutil.copyfileobj(src, out)
                os.fchmod(out.fileno(), item.mode)
                out.flush()
                os.fsync(out.fileno())
            expected = checksum
            if not matches(replace(item, path=new), expected):
                raise ValueError(f"Staging verification failed: {item.source}")
            if os.path.lexists(dest):
                if matches(item, expected):
                    shutil.rmtree(tmp)
                    return None, expected
                os.link(dest, tmp / "old", follow_symlinks=False)
            return tmp, expected
        except BaseException:
            shutil.rmtree(tmp)
            raise


def apply(bundle, items, service, *, owner):
    checksums = verify_bundle(bundle, items)
    retain = False
    units = list(dict.fromkeys(item.service for item in items if item.service))
    initial = {u: (service(u, "is-enabled"), service(u, "is-active")) for u in units}
    staged, expected, installed, touched = {}, {}, [], []
    audio_consumers = []
    pipewire_reloaded = False
    try:
        for item in items:
            if item.source == "app/chariox-app.service":
                entry = next(i for i in items if i.source == "app/chariox.desktop")
                grid = staged[entry] / "new" if entry in staged else entry.path
                command = next(line[5:] for line in grid.read_bytes().splitlines() if line.startswith(b"Exec="))
                item = replace(item, substitutions=((b"@APP_EXEC@", command),))
            tmp, expected[item] = stage(bundle, item, owner if item.user else None, checksums[item.source])
            if tmp:
                staged[item] = tmp
        changed = {item.service for item in staged if item.service}
        udev_changed = any(item.source.startswith("udev/") for item in staged)
        if udev_changed:
            # Input udev rules grant seat uaccess to ringd (volume keys), kiosk (power/touch) and kernel (power key).
            changed.update({"chariox-ringd", "chariox-kiosk", "chariox-kernel"} & set(units))
        wireplumber_changed = any(item.source == "audio/51-oneplus6-mic-quantum.conf" for item in staged)
        if wireplumber_changed:
            # Restarting pipewire/pipewire-pulse disconnects Chromium's cached PulseAudio client,
            # so restart chariox-kiosk (or chariox-app) and chariox-ringd cleanly after pipewire-reload.
            audio_consumers = [
                u for u in ("chariox-ringd", "chariox-kiosk", "chariox-app")
                if u in initial and initial[u][1]
            ]
            changed.update({"chariox-ringd", "chariox-kiosk", "chariox-app"} & set(units))
        for item, tmp in staged.items():
            with as_owner(owner if item.user else None):
                try:
                    os.replace(tmp / "new", item.path)
                finally:
                    if not (tmp / "new").exists():
                        installed.append(item)
        if staged:
            service(None, "daemon-reload")
        if udev_changed:
            service(None, "udev-reload")
        if wireplumber_changed:
            pipewire_reloaded = True
            service(None, "pipewire-reload")
        for unit in units:
            enabled, active = initial[unit]
            if enabled and active and unit not in changed:
                continue
            touched.append(unit)
            if not enabled:
                service(unit, "enable")
            if not active or unit in changed:
                service(unit, "restart")
        for item in expected:
            with as_owner(owner if item.user else None):
                if not matches(item, expected[item]):
                    raise RuntimeError(f"Installed file verification failed: {item.path}")
        for unit in units:
            if not service(unit, "is-enabled") or not service(unit, "is-active"):
                raise RuntimeError(f"Service verification failed: {unit}")
    except BaseException as error:
        # Do not let another interruption discard the only copies during rollback.
        retain = True
        failures = []

        def restore(action, *args):
            try:
                action(*args)
            except Exception as exc:
                failures.append(str(exc))

        for unit in reversed(touched):
            if not initial[unit][1]:
                restore(service, unit, "stop")
            if not initial[unit][0]:
                restore(service, unit, "disable")
        for item in reversed(installed):
            with as_owner(owner if item.user else None):
                old = staged[item] / "old"
                if old.exists():
                    restore(os.replace, old, item.path)
                else:
                    restore(item.path.unlink)
        if installed:
            restore(service, None, "daemon-reload")
        if any(item.source.startswith("udev/") for item in installed):
            restore(service, None, "udev-reload")
        if pipewire_reloaded and any(item.source == "audio/51-oneplus6-mic-quantum.conf" for item in installed):
            restore(service, None, "pipewire-reload")
        rollback_restarts = list(touched)
        if pipewire_reloaded:
            for unit in audio_consumers:
                if unit not in rollback_restarts:
                    rollback_restarts.append(unit)
        for unit in rollback_restarts:
            if initial[unit][1]:
                restore(service, unit, "restart")
        def check_restored(unit):
            if (service(unit, "is-enabled"), service(unit, "is-active")) != initial[unit]:
                raise RuntimeError(f"Could not restore service state for {unit}")

        for unit in rollback_restarts:
            restore(check_restored, unit)
        if failures:
            raise RuntimeError(f"Rollback incomplete: {failures}. Retained {list(staged.values())}") from error
        retain = False
        raise
    finally:
        if not retain:
            for item, tmp in staged.items():
                with as_owner(owner if item.user else None):
                    shutil.rmtree(tmp)


def service_manager(owner):
    user = ["runuser", "-u", owner.pw_name, "--", "env", f"HOME={owner.pw_dir}",
            f"XDG_RUNTIME_DIR=/run/user/{owner.pw_uid}", "systemctl", "--user"]

    def control(unit, action):
        if action == "daemon-reload":
            for cmd in (["systemctl"], user):
                subprocess.run([*cmd, action], check=True, timeout=30)
            return
        if action == "udev-reload":
            for cmd in (
                ["udevadm", "control", "--reload-rules"],
                ["udevadm", "trigger", "--subsystem-match=input"],
                ["udevadm", "settle", "--timeout=10"],
            ):
                subprocess.run(cmd, check=True, timeout=30)
            return
        if action == "pipewire-reload":
            subprocess.run(
                [*user, "restart", "pipewire.service", "pipewire-pulse.service", "wireplumber.service"],
                check=True,
                timeout=30,
            )
            return
        cmd = user if unit in ("chariox-ringd", "chariox-kernel", "chariox-app") else ["systemctl"]
        args = [*cmd, action, unit + ".service"]
        if action.startswith("is-"):
            if action == "is-enabled":
                load = subprocess.check_output([*cmd, "show", "-p", "LoadState", "--value", unit + ".service"],
                                               text=True, timeout=10).strip()
                if load == "not-found":
                    return False
                if load != "loaded":
                    raise RuntimeError(f"Cannot update {unit} in state {load}")
            result = subprocess.run(args, text=True, stdout=subprocess.PIPE, timeout=10)
            state = result.stdout.strip()
            if state in ("enabled", "active"):
                return True
            if state in ("disabled", "inactive", "failed", "not-found"):
                return False
            raise RuntimeError(f"Cannot determine {action} for {unit}: {state}")
        subprocess.run(args, check=True, timeout=120)
        if action == "restart":
            time.sleep(1)
            if not control(unit, "is-active"):
                raise RuntimeError(f"{unit} did not stay active after restart")

    return control


def main():
    os.umask(0o022)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--user", default="mobian")
    args = parser.parse_args()
    owner = pwd.getpwnam(args.user)
    if os.getuid() != 0 or owner.pw_uid == 0:
        parser.error("run as root and specify the existing non-root phone owner")
    home = Path(owner.pw_dir)
    bundle = Path(__file__).resolve().parent
    with as_owner(owner):
        installed = (home / ".local/bin/chariox-kernel").is_file()
    if not (bundle / "BUILD_INFO").is_file() or not installed:
        parser.error("use the complete phone image on an already provisioned phone")
    warn_missing_browser_desktop_tools()
    warn_missing_sensor_daemon()
    items = release_files(owner.pw_name, home, Path("/"), kiosk=Path("/etc/chariox/lockdown").exists(), bundle=bundle)

    def interrupt(*_):
        raise InterruptedError("Phone update interrupted")

    with as_owner(owner):
        fd = os.open(home / ".local/share/chariox/.install.lock", os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for sig in (signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, interrupt)
        apply(bundle, items, service_manager(owner), owner=owner)
    print(f"Verified {len(items)} application files and their services.")


if __name__ == "__main__":
    main()

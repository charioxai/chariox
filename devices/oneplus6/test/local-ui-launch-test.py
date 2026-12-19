#!/usr/bin/env python3
"""Host-runnable unit tests for OnePlus 6 local-UI launch URL and loopback probe rules."""
import os
import stat
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import urlsplit

REPO = Path(__file__).resolve().parents[3]
KIOSK_SESSION = REPO / "devices/oneplus6/bundle/lockdown/kiosk-session"
KIOSK_START = REPO / "devices/oneplus6/bundle/lockdown/kiosk-start"


def extract_app_url(env: dict[str, str]) -> str:
    """Source kiosk-session functions (stopping before main loop) and invoke app_url."""
    lines = KIOSK_SESSION.read_text().splitlines()
    fn_lines = []
    for line in lines:
        if line.startswith("osk_data_home="):
            break
        fn_lines.append(line)
    script = "\n".join(fn_lines) + "\napp_url\n"
    return subprocess.check_output(["sh", "-c", script], env=env, text=True).strip()


def test_local_ui_preferred_when_bundle_present():
    with tempfile.TemporaryDirectory() as tmp:
        tmp_path = Path(tmp)
        home = tmp_path / "home"
        bin_dir = home / ".local/bin"
        ui_dir = tmp_path / "web-ui"
        bin_dir.mkdir(parents=True)
        ui_dir.mkdir(parents=True)
        (ui_dir / "index.html").write_text("<!doctype html><html></html>")

        fake_kernel = bin_dir / "chariox-kernel"
        fake_kernel.write_text(
            "#!/bin/sh\n"
            'if [ "$1" = "--local-ui-ticket" ]; then\n'
            "  inset=\n"
            "  while [ $# -gt 0 ]; do\n"
            '    if [ "$1" = "--top-inset" ]; then inset="&top_inset=$2"; shift; fi\n'
            "    shift\n"
            "  done\n"
            '  printf "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1%s&machine=kernel-phone#local_ui_ticket=tok123\\n" "$inset"\n'
            "  exit 0\n"
            "fi\n"
            "exit 1\n"
        )
        fake_kernel.chmod(0o755)

        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(home),
            "CHARIOX_KERNEL_UI_DIR": str(ui_dir),
            "CHARIOX_KIOSK_URL": "https://staging.chariox.com/terminal?kiosk=1&top_inset=32",
        }
        url = extract_app_url(env)
        assert url == "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&machine=kernel-phone#local_ui_ticket=tok123", url

        # AT-SPI mode preserves local_wifi=1 before #fragment.
        env["CHARIOX_KIOSK_AT_SPI"] = "1"
        url_atspi = extract_app_url(env)
        assert url_atspi == "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&machine=kernel-phone&local_wifi=1#local_ui_ticket=tok123", url_atspi

        # Without local UI bundle, falls back cleanly to CHARIOX_KIOSK_URL.
        env["CHARIOX_KERNEL_UI_DIR"] = str(tmp_path / "missing-ui")
        fallback = extract_app_url(env)
        assert fallback == "https://staging.chariox.com/terminal?kiosk=1&top_inset=32", fallback


def test_kiosk_start_loopback_probe_policy():
    source = KIOSK_START.read_text()
    assert 'def _is_loopback_http_url(uri):' in source
    assert 'parsed.hostname == "127.0.0.1"' in source
    assert 'probe_proto = "=http" if _is_loopback_http_url(url) else "=https"' in source
    assert 'probe_url = url.split("#", 1)[0]' in source
    assert 'if (uri.startswith("https://") or _is_loopback_http_url(uri)) and interactive(page):' in source

    def is_loopback_http(url: str) -> bool:
        p = urlsplit(url)
        return (
            p.scheme == "http"
            and p.hostname == "127.0.0.1"
            and p.port is not None
            and p.username is None
            and p.password is None
        )

    assert is_loopback_http("http://127.0.0.1:44123/terminal?local_ui=1#local_ui_ticket=abc")
    assert not is_loopback_http("http://localhost:44123/terminal?local_ui=1")
    assert not is_loopback_http("http://127.0.0.1/terminal?local_ui=1")
    assert not is_loopback_http("http://user:pass@127.0.0.1:44123/terminal")
    assert not is_loopback_http("http://example.com:80/terminal")
    assert not is_loopback_http("https://staging.chariox.com/terminal")


if __name__ == "__main__":
    test_local_ui_preferred_when_bundle_present()
    test_kiosk_start_loopback_probe_policy()
    print("PASS local-ui-launch-test.py (2/2)")

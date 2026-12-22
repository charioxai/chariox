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


def test_kiosk_start_ticket_refresh_and_backoff():
    """Execute the real _refresh_local_ui_url and _retry_delay_secs helpers from kiosk-start."""
    import ast
    from urllib.parse import parse_qs

    source = KIOSK_START.read_text()
    tree = ast.parse(source)
    ns = {"os": os, "subprocess": subprocess, "urlsplit": urlsplit, "parse_qs": parse_qs}
    wanted = {"_RETRY_BACKOFF_SECS", "_is_loopback_http_url", "_retry_delay_secs", "_refresh_local_ui_url"}
    for node in tree.body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id in wanted for t in node.targets):
            exec(compile(ast.Module([node], []), str(KIOSK_START), "exec"), ns)
        elif isinstance(node, ast.FunctionDef) and node.name in wanted:
            exec(compile(ast.Module([node], []), str(KIOSK_START), "exec"), ns)

    retry_delay = ns["_retry_delay_secs"]
    refresh = ns["_refresh_local_ui_url"]
    assert [retry_delay(n) for n in (1, 2, 3, 4, 5, 10)] == [2, 5, 10, 15, 15, 15]

    with tempfile.TemporaryDirectory() as tmp:
        home = Path(tmp)
        bin_dir = home / ".local/bin"
        bin_dir.mkdir(parents=True)
        counter = home / "count"
        counter.write_text("0")
        fake_kernel = bin_dir / "chariox-kernel"
        fake_kernel.write_text(
            "#!/bin/sh\n"
            f'n=$(( $(cat "{counter}") + 1 ))\n'
            f'printf "%s" "$n" > "{counter}"\n'
            "inset=\n"
            'while [ $# -gt 0 ]; do\n'
            '  if [ "$1" = "--top-inset" ]; then inset="&top_inset=$2"; shift; fi\n'
            "  shift\n"
            "done\n"
            'printf "http://127.0.0.1:$((45000 + n))/terminal?local_ui=1&kiosk=1%s&machine=kernel-phone#local_ui_ticket=fresh-$n\\n" "$inset"\n'
        )
        fake_kernel.chmod(0o755)

        stale = "http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1&top_inset=32&local_wifi=1&machine=kernel-phone#local_ui_ticket=old-1"
        fresh1 = refresh(stale, home=str(home))
        assert fresh1 == "http://127.0.0.1:45001/terminal?local_ui=1&kiosk=1&top_inset=32&machine=kernel-phone&local_wifi=1#local_ui_ticket=fresh-1", fresh1
        fresh2 = refresh(fresh1, home=str(home))
        assert fresh2 == "http://127.0.0.1:45002/terminal?local_ui=1&kiosk=1&top_inset=32&machine=kernel-phone&local_wifi=1#local_ui_ticket=fresh-2", fresh2
        assert fresh2 != fresh1

        # Non-loopback URLs are untouched and never invoke chariox-kernel.
        cloud = "https://staging.chariox.com/terminal?kiosk=1"
        assert refresh(cloud, home=str(home)) == cloud
        assert counter.read_text() == "2"

        # Invalid/non-loopback output from binary is ignored safely.
        fake_kernel.write_text("#!/bin/sh\necho https://evil.example/terminal\n")
        assert refresh(fresh2, home=str(home)) == fresh2


def test_kiosk_start_follows_restarted_kernel():
    """Row 1478: the real endpoint helpers tell a new kernel run from the one the page was opened on."""
    import ast

    tree = ast.parse(KIOSK_START.read_text())
    ns = {"os": os}
    wanted = {"_local_ui_endpoint_path", "_endpoint_identity", "_kernel_replaced"}
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and node.name in wanted:
            exec(compile(ast.Module([node], []), str(KIOSK_START), "exec"), ns)
    path_of, identity, replaced = ns["_local_ui_endpoint_path"], ns["_endpoint_identity"], ns["_kernel_replaced"]

    # Same lookup as `chariox-kernel --local-ui-ticket`: explicit file, then CHARIOX_HOME, then ~/.chariox.
    assert path_of({"CHARIOX_KERNEL_UI_ENDPOINT_FILE": " /x/ep.json ", "CHARIOX_HOME": "/h", "HOME": "/u"}) == "/x/ep.json"
    assert path_of({"CHARIOX_HOME": "/h", "HOME": "/u"}) == "/h/private/local-ui.json"
    assert path_of({"CHARIOX_HOME": "  ", "HOME": "/u"}) == "/u/.chariox/private/local-ui.json"

    with tempfile.TemporaryDirectory() as tmp:
        ep = Path(tmp) / "local-ui.json"
        assert identity(str(ep)) is None

        def publish(port):
            # chariox-kernel writes a temp file and renames it over the endpoint once per run.
            part = Path(tmp) / "local-ui.json.tmp"
            part.write_text('{"port": %d, "secret": "never-read"}' % port)
            os.replace(part, ep)

        publish(44677)
        first = identity(str(ep))
        assert first is not None
        assert identity(str(ep)) == first
        assert not replaced(first, identity(str(ep))), "the same run must never relaunch the browser"
        ep.unlink()
        assert not replaced(first, identity(str(ep))), "a stopped kernel cannot mint a ticket: keep waiting"
        publish(43120)
        assert replaced(first, identity(str(ep))), "a new kernel run must relaunch the browser"
        assert not replaced(None, identity(str(ep))), "without a recorded run there is nothing to compare"

    source = KIOSK_START.read_text()
    assert "GLib.timeout_add_seconds(_KERNEL_WATCH_SECS, watch_kernel)" in source
    assert "launched_kernel = _endpoint_identity(endpoint)" in source


def test_lockdown_url_allowlist_has_no_invalid_port_wildcard():
    lockdown = (REPO / "devices/oneplus6/lockdown.sh").read_text()
    assert 'policy["URLAllowlist"] = [site, "http://127.0.0.1", "ws://127.0.0.1", *sign_in, *extra]' in lockdown
    assert 'policy["URLAllowlist"] = [site, "http://127.0.0.1:*"' not in lockdown
    assert 'app_origin = [f"{app.scheme}://{app.netloc}", "http://127.0.0.1:*"]' in lockdown


if __name__ == "__main__":
    test_local_ui_preferred_when_bundle_present()
    test_kiosk_start_loopback_probe_policy()
    test_kiosk_start_ticket_refresh_and_backoff()
    test_kiosk_start_follows_restarted_kernel()
    test_lockdown_url_allowlist_has_no_invalid_port_wildcard()
    print("PASS local-ui-launch-test.py (5/5)")

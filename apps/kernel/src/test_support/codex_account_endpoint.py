#!/usr/bin/env python3
"""Synthetic Codex account WebSocket endpoint for router unit tests."""
import base64
import hashlib
import json
import os
import pathlib
import socket
import struct
import threading
import time

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def recv_exact(conn: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = conn.recv(n - len(buf))
        if not chunk:
            raise EOFError
        buf.extend(chunk)
    return bytes(buf)


def ws_recv(conn: socket.socket):
    while True:
        hdr = recv_exact(conn, 2)
        opcode = hdr[0] & 0x0F
        masked = (hdr[1] & 0x80) != 0
        length = hdr[1] & 0x7F
        if length == 126:
            length = struct.unpack("!H", recv_exact(conn, 2))[0]
        elif length == 127:
            length = struct.unpack("!Q", recv_exact(conn, 8))[0]
        mask = recv_exact(conn, 4) if masked else None
        payload = bytearray(recv_exact(conn, length))
        if mask is not None:
            for i in range(length):
                payload[i] ^= mask[i & 3]
        if opcode == 0x8:  # close
            return None
        if opcode == 0x9:  # ping -> pong
            ws_send(conn, bytes(payload), opcode=0xA)
            continue
        if opcode == 0x1:  # text
            return payload.decode("utf-8", errors="replace")


def ws_send(conn: socket.socket, data: bytes, opcode: int = 0x1):
    header = bytearray([0x80 | opcode])
    n = len(data)
    if n < 126:
        header.append(n)
    elif n < 65536:
        header.append(126)
        header.extend(struct.pack("!H", n))
    else:
        header.append(127)
        header.extend(struct.pack("!Q", n))
    conn.sendall(bytes(header) + data)


def ws_send_json(conn: socket.socket, obj):
    ws_send(conn, json.dumps(obj).encode("utf-8"))


def handle_client(conn: socket.socket):
    try:
        conn.settimeout(5.0)
        head = b""
        while b"\r\n\r\n" not in head:
            chunk = conn.recv(4096)
            if not chunk:
                return
            head += chunk
            if len(head) > 65536:
                return
        req_text = head.decode("utf-8", errors="replace")
        first_line = req_text.splitlines()[0] if req_text else ""
        if first_line.startswith("GET /readyz "):
            conn.sendall(
                b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            return
        ws_key = None
        for line in req_text.splitlines()[1:]:
            if ":" in line:
                k, v = line.split(":", 1)
                if k.strip().lower() == "sec-websocket-key":
                    ws_key = v.strip()
                    break
        if not ws_key:
            return
        accept = base64.b64encode(
            hashlib.sha1((ws_key + WS_GUID).encode("ascii")).digest()
        ).decode("ascii")
        conn.sendall(
            (
                "HTTP/1.1 101 Switching Protocols\r\n"
                "Upgrade: websocket\r\n"
                "Connection: Upgrade\r\n"
                f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
            ).encode("ascii")
        )
        conn.settimeout(None)
        while True:
            text = ws_recv(conn)
            if text is None:
                break
            try:
                request = json.loads(text)
            except Exception:
                continue
            if "id" not in request:
                continue
            req_id = request["id"]
            method = request.get("method")
            if method == "model/list":
                raw = os.environ.get("CTXFIX_ACCOUNT_MODELS", "").strip()
                if raw:
                    ids = [x.strip() for x in raw.split(",") if x.strip()]
                else:
                    ids = ["gpt-5.6"]
                models = [
                    {
                        "id": mid,
                        "model": mid,
                        "isDefault": idx == 0,
                        "supportedReasoningEfforts": [{"reasoningEffort": "high"}],
                    }
                    for idx, mid in enumerate(ids)
                ]
                result = {"data": models}
            elif method == "account/read":
                home = os.environ.get("CODEX_HOME")
                authenticated = False
                if home:
                    auth_path = pathlib.Path(home) / "auth.json"
                    if auth_path.exists():
                        authenticated = "synthetic-accepted-login" in auth_path.read_text(
                            errors="replace"
                        )
                if authenticated:
                    result = {
                        "account": {"email": "accepted@example.invalid"},
                        "requiresOpenaiAuth": True,
                    }
                else:
                    result = {"account": None, "requiresOpenaiAuth": True}
            elif method == "account/login/start":
                result = {
                    "type": "chatgptDeviceCode",
                    "loginId": "synthetic-pending",
                    "verificationUrl": "https://example.invalid/device",
                    "userCode": "SYNTHETIC",
                }
            else:
                result = {}
            ws_send_json(conn, {"id": req_id, "result": result})
            if method == "account/login/start":
                approval = os.environ.get("CTXFIX_ACCOUNT_LOGIN_COMPLETE")
                if approval:
                    ws_send_json(
                        conn,
                        {
                            "method": "account/login/completed",
                            "params": {"loginId": "another-attempt", "success": True},
                        },
                    )
                    approval_path = pathlib.Path(approval)
                    while not approval_path.exists():
                        time.sleep(0.01)
                    codex_home = pathlib.Path(os.environ["CODEX_HOME"])
                    (codex_home / "auth.json").write_text(
                        '{"tokens":{"access_token":"synthetic-accepted-login-new-device"}}'
                    )
                    ws_send_json(
                        conn,
                        {
                            "method": "account/login/completed",
                            "params": {
                                "loginId": "synthetic-pending",
                                "success": True,
                            },
                        },
                    )
    except Exception:
        pass
    finally:
        try:
            conn.close()
        except Exception:
            pass


def main():
    endpoint = os.environ["CTXFIX_ACCOUNT_LISTEN"]
    addr = endpoint.removeprefix("ws://")
    host, port_s = addr.rsplit(":", 1)
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind((host, int(port_s)))
    srv.listen(32)
    with open(os.environ["CTXFIX_ACCOUNT_LOG"], "a") as log:
        log.write(f"{os.getpid()}\n")
        log.flush()
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=handle_client, args=(conn,), daemon=True).start()


if __name__ == "__main__":
    main()

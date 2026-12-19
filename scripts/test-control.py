#!/usr/bin/env python3
"""Client for Diddy's test-control hook (Cargo feature `test-control`).

    test-control.py --port 47001 status
    test-control.py --port 47001 login '{"homeserver":"example.org","user":"alice","password":"..."}'
    test-control.py --port 47001 join_call '{"room_id":"!abc:example.org"}'
    test-control.py --port 47001 call_state

Sends `{"cmd": <cmd>, ...<json>}` as one line to 127.0.0.1:<port> and prints the
reply as pretty JSON. The exit status is 0 when the reply has "ok": true, 1 when
the app answered with an error, 2 when it could not be reached. Protocol:
crates/diddy/TEST_CONTROL.md. Python 3 standard library only; works over ssh.
"""

import argparse
import json
import socket
import sys


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--port", type=int, required=True, help="DIDDY_TEST_CONTROL port")
    parser.add_argument("--host", default="127.0.0.1", help="default 127.0.0.1 (the app listens there only)")
    parser.add_argument("--timeout", type=float, default=240.0, help="seconds to wait for the reply")
    parser.add_argument("--compact", action="store_true", help="print one line instead of indented JSON")
    parser.add_argument("cmd", help="status, login, open_room, send_message, join_call, leave_call, set_mute, "
                        "select_devices, list_devices, call_state, setup_recovery, recover, ping, quit")
    parser.add_argument("json", nargs="?", default="{}", help='arguments as a JSON object, e.g. \'{"room_id":"!x:y"}\'')
    args = parser.parse_args()

    try:
        extra = json.loads(args.json)
    except json.JSONDecodeError as err:
        print(f"arguments are not valid JSON: {err}", file=sys.stderr)
        return 2
    if not isinstance(extra, dict):
        print("arguments must be a JSON object", file=sys.stderr)
        return 2
    request = {**extra, "cmd": args.cmd}

    try:
        with socket.create_connection((args.host, args.port), timeout=10) as sock:
            sock.settimeout(args.timeout)
            sock.sendall((json.dumps(request) + "\n").encode())
            data = b""
            while not data.endswith(b"\n"):
                chunk = sock.recv(65536)
                if not chunk:
                    break
                data += chunk
    except OSError as err:
        print(f"cannot talk to {args.host}:{args.port}: {err}", file=sys.stderr)
        return 2
    if not data:
        print("the app closed the connection without a reply", file=sys.stderr)
        return 2
    try:
        reply = json.loads(data)
    except json.JSONDecodeError:
        print(data.decode(errors="replace"))
        return 2
    print(json.dumps(reply, indent=None if args.compact else 2))
    return 0 if reply.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main())

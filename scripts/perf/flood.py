"""Many messages a second from a homeserver that cannot take as many.

Synapse with SQLite stores about 25 messages a second, so this stands between it and the app and
adds made-up messages to the room list's answers of sliding sync, as many as are due. All else goes
through as it is. To the app they are like any others; only the server does not know them, so it
refuses the read receipts for them.
"""

import http.client
import http.server
import json
import secrets
import sys
import threading
import time


class Proxy(http.server.ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, port, server_port):
        super().__init__(("127.0.0.1", port), Handler)
        self.server_port_behind = server_port
        self.lock = threading.Lock()
        self.messages, self.began, self.rate, self.delivered = [], None, 0, 0
        self.answers = 0
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def handle_error(self, request, client_address):
        # At the end of a run the app and the homeserver go away in the middle of requests.
        if not isinstance(sys.exception(), (ConnectionError, http.client.RemoteDisconnected)):
            super().handle_error(request, client_address)

    def start(self, messages, rate):
        """`messages`: (room, sender, text), `rate` a second from now on."""
        with self.lock:
            self.messages, self.rate, self.delivered, self.answers = messages, rate, 0, 0
            self.began = time.time()

    def due(self):
        """How many messages are to be there by now and are not."""
        with self.lock:
            if self.began is None:
                return 0
            wanted = int((time.time() - self.began) * self.rate)
            return min(wanted, len(self.messages)) - self.delivered

    def left(self):
        with self.lock:
            return self.began is not None and self.delivered < len(self.messages)

    def add_to(self, answer):
        count = self.due()
        with self.lock:
            first = self.delivered
            for number in range(first, first + count):
                room, sender, text = self.messages[number]
                room = answer.setdefault("rooms", {}).setdefault(room, {})
                room["bump_stamp"] = 10_000_000 + number
                room["num_live"] = room.get("num_live", 0) + 1
                room.setdefault("timeline", []).append({
                    "type": "m.room.message", "sender": f"@{sender}:localhost",
                    "event_id": "$" + secrets.token_urlsafe(32),
                    "origin_server_ts": int(time.time() * 1000),
                    "content": {"msgtype": "m.text", "body": text}, "unsigned": {}})
            self.delivered += count
            self.answers += count > 0


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        path, proxy = self.path, self.server
        listed = "/sync" in path and b'"conn_id":"room-list"' in body
        if listed and proxy.left():
            while proxy.left() and not proxy.due():
                time.sleep(.005)
            # What is real comes along if it is there.
            path, _, query = path.partition("?")
            keep = [part for part in query.split("&") if part and not part.startswith("timeout=")]
            path += "?" + "&".join([*keep, "timeout=0"])
        headers = {name: value for name, value in self.headers.items()
                   if name.lower() not in ("host", "connection", "accept-encoding")}
        behind = http.client.HTTPConnection("127.0.0.1", proxy.server_port_behind, timeout=120)
        try:
            behind.request(self.command, path, body, headers)
            reply = behind.getresponse()
            content = reply.read()
        finally:
            behind.close()
        if listed and reply.status == 200 and proxy.left():
            answer = json.loads(content)
            proxy.add_to(answer)
            content = json.dumps(answer).encode()
        self.send_response(reply.status)
        for name, value in reply.getheaders():
            if name.lower() not in ("connection", "content-length", "transfer-encoding"):
                self.send_header(name, value)
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(content)

    do_GET = do_POST = do_PUT = do_DELETE = do_HEAD = do_OPTIONS = answer

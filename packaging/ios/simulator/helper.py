"""Does on the Mac what the tests in a simulator cannot: `helper.py <device> <directory>`.

`GET /<name>.png` on 127.0.0.1:8009 answers once a picture of the simulator is in the directory. The
Mac may take long for one, so it is tried again.

Meanwhile it asks the app through its remote control (crates/diddy/TEST_CONTROL.md) whether it still
answers. When it does not, `hang-<time>.txt` says what each of its threads was doing.
"""

import socket
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

device, directory = sys.argv[1], Path(sys.argv[2])
CONTROL = ("127.0.0.1", 48123)


class Pictures(BaseHTTPRequestHandler):
    def do_GET(self):
        file = directory / Path(self.path).name
        taken = any(self.take(file) for _ in range(3))
        self.send_response(200 if taken else 500)
        self.end_headers()

    @staticmethod
    def take(file):
        command = ["xcrun", "simctl", "io", device, "screenshot", str(file)]
        try:
            return subprocess.run(command, timeout=25, capture_output=True).returncode == 0
        except subprocess.TimeoutExpired:
            return False


def answers():
    """Whether the main thread of the app answers; True as well while no app runs."""
    try:
        connection = socket.create_connection(CONTROL, timeout=5)
    except OSError:
        return True
    with connection:
        connection.settimeout(10)
        try:
            connection.sendall(b'{"cmd":"ping"}\n')
            connection.recv(1024)
        except TimeoutError:
            return False
        except OSError:
            pass
    return True


def watch():
    left = 12
    while left:
        time.sleep(5)
        if answers():
            continue
        left -= 1
        clock = time.strftime("%H-%M-%S", time.gmtime())
        file = directory / f"hang-{clock}.txt"
        print("the app hangs, see", file, flush=True)
        subprocess.run(["sample", "diddy-ios", "2", "-file", str(file)], capture_output=True)
        time.sleep(20)


threading.Thread(target=watch, daemon=True).start()
HTTPServer(("127.0.0.1", 8009), Pictures).serve_forever()

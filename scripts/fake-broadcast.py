#!/usr/bin/env python3
"""Plays the recording extension of the iOS app (ios/DiddyBroadcast) for a Diddy started with
DIDDY_TEST_PHONE_SCREEN=1 (see crates/diddy/TEST_CONTROL.md): sends a JPEG over and over, with a tone.

usage: fake-broadcast.py PICTURE.jpg [SECONDS]
"""

import math
import socket
import struct
import sys
import time


def message(kind: int, payload: bytes = b"") -> bytes:
    return b"DDB1" + bytes([kind]) + struct.pack(">I", len(payload)) + payload


def tone(start: int, frames: int) -> bytes:
    """440 Hz at 44.1 kHz, 16 bits, stereo, the higher byte first."""
    head = struct.pack(">d8I", 44100.0, 0x6C70636D, 0xE, 4, 1, 4, 2, 16, frames)
    samples = b"".join(
        struct.pack(">2h", *[int(8000 * math.sin(2 * math.pi * 440 * (start + i) / 44100))] * 2)
        for i in range(frames)
    )
    return head + samples


def main() -> None:
    with open(sys.argv[1], "rb") as file:
        picture = file.read()
    seconds = float(sys.argv[2]) if len(sys.argv) > 2 else 10.0
    with socket.create_connection(("127.0.0.1", 47812), timeout=5) as connection:
        connection.sendall(message(1, b'{"v":2}'))
        print("configuration:", connection.recv(1024)[9:].decode())
        frames = 44100 // 15
        for index in range(int(seconds * 15)):
            started = time.monotonic()
            connection.sendall(message(2, picture))
            connection.sendall(message(5, tone(index * frames, frames)))
            time.sleep(max(0.0, 1 / 15 - (time.monotonic() - started)))
        connection.sendall(message(3))


if __name__ == "__main__":
    main()

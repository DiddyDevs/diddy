"""Sends commands to oldview.py, one per argument: `python3 ctl.py "nav URL" "js 1+1"`."""
import socket
import sys

with socket.create_connection(("127.0.0.1", 9333)) as s:
    f = s.makefile("rw")
    for command in sys.argv[1:]:
        f.write(command.replace("\n", " ") + "\n")
        f.flush()
        print(f.readline().rstrip())

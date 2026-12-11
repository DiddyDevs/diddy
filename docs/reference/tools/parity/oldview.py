"""A WebKitGTK window for the old client's web build, driven over a local socket.

Needs PyGObject with WebKit2 4.1 (Debian/Ubuntu: python3-gi, gir1.2-webkit2-4.1). Start it on
an X display (`DISPLAY=:98 python3 oldview.py`), then send it commands with ctl.py:
`nav URL`, `size W H`, `js CODE` (prints the result). Screenshots are taken of the display
(see pair.sh), because WebKit's own snapshot needs a compositor.
"""
import socket
import threading

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2  # noqa: E402

PORT = 9333

win = Gtk.Window()
win.set_default_size(1280, 800)
win.move(0, 0)
view = WebKit2.WebView()
win.add(view)
win.connect("destroy", Gtk.main_quit)
win.show_all()


def run(cmd, arg, out, done):
    if cmd == "nav":
        view.load_uri(arg)
        done.set()
    elif cmd == "size":
        w, h = map(int, arg.split())
        win.resize(w, h)
        done.set()
    elif cmd == "js":
        def finished(v, res):
            try:
                value = v.evaluate_javascript_finish(res)
                out[0] = value.to_string() if value else "null"
            except GLib.Error as e:
                out[0] = "ERR " + e.message
            done.set()
        view.evaluate_javascript(arg, -1, None, None, None, finished)
    else:
        out[0] = "unknown command"
        done.set()
    return False


def handle(conn):
    f = conn.makefile("rw")
    for line in f:
        cmd, _, arg = line.rstrip("\n").partition(" ")
        out, done = ["ok"], threading.Event()
        GLib.idle_add(run, cmd, arg, out, done)
        done.wait(60)
        f.write(out[0].replace("\n", "\\n") + "\n")
        f.flush()


def serve():
    srv = socket.socket()
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", PORT))
    srv.listen(4)
    while True:
        conn, _ = srv.accept()
        threading.Thread(target=handle, args=(conn,), daemon=True).start()


threading.Thread(target=serve, daemon=True).start()
Gtk.main()

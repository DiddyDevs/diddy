#!/usr/bin/env python3
"""Measures Diddy under load: the same scenarios against any binary with the feature `profiling`.

    run.py prepare --binary B --seed S --out O     initial sync, and the state all others start from
    run.py measure --binary B --out O              every other scenario
    run.py report  --out O                         metrics.json and flame graphs from what is there

S is a folder that `homeserver.py` has seeded; nothing in it is changed. O keeps the state
(O/state), what each run measured (O/runs) and the results. `measure` starts every run from a copy
of O/state, so runs are alike and another binary can be measured later: give it an O of its own
with the same `state`. Needs Xvfb, dbus-daemon, a software Vulkan driver (lavapipe), and a Python
with Synapse for the homeserver (--python).
"""

import argparse
import collections
import ctypes
import glob
import json
import os
import random
import shutil
import signal
import socket
import subprocess
import sys
import time
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import flame  # noqa: E402
import flood  # noqa: E402
import homeserver  # noqa: E402

CONTROL = 47900
DISPLAY = ":179"
SIZE = (1440, 900)
SWITCHES = 30
# Frames a second while nothing happens but the blinking of the caret.
CARET = 3
TEXT = ("the quick brown fox jumps over the lazy dog while nobody in the room reads what it says "
        "because everybody waits for the build to finish and then goes home to have dinner with "
        "the family and friends ok bye")[:200]
QUERIES = ("meeting", "green build", "ada", "layout", "zzz nothing")
SCENARIOS = ("start", "idle", "switch", "scroll", "type", "search", "members", "flood")


def control(cmd, timeout=240, **arguments):
    with socket.create_connection(("127.0.0.1", CONTROL), timeout=5) as link:
        link.settimeout(timeout)
        link.sendall((json.dumps({"cmd": cmd, **arguments}) + "\n").encode())
        reply = b""
        while not reply.endswith(b"\n"):
            part = link.recv(1 << 20)
            if not part:
                raise RuntimeError(f"{cmd}: the app closed the connection")
            reply += part
    reply = json.loads(reply)
    if not reply.pop("ok"):
        raise RuntimeError(f"{cmd}: {reply['error']}")
    return reply


def until(what, done, timeout=120, every=.1):
    end = time.time() + timeout
    while time.time() < end:
        try:
            found = done()
            if found:
                return found
        except OSError:
            pass
        time.sleep(every)
    raise RuntimeError(f"waited {timeout} s for {what}")


def focus():
    """Gives the window the keyboard, as a window manager would: GPUI draws others less often."""
    x11 = ctypes.CDLL("libX11.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    display = ctypes.c_void_p(x11.XOpenDisplay(DISPLAY.encode()))
    window = ctypes.c_ulong(x11.XDefaultRootWindow(display))
    unused, children = ctypes.c_ulong(), ctypes.POINTER(ctypes.c_ulong)()
    count = ctypes.c_uint()
    x11.XQueryTree(display, window, ctypes.byref(unused), ctypes.byref(unused),
                   ctypes.byref(children), ctypes.byref(count))
    shown = ctypes.create_string_buffer(256)
    found = 0
    for child in children[:count.value]:
        # `map_state` of XWindowAttributes: 2 is on screen.
        x11.XGetWindowAttributes(display, ctypes.c_ulong(child), shown)
        if ctypes.c_int.from_buffer(shown, 92).value == 2:
            x11.XSetInputFocus(display, ctypes.c_ulong(child), 1, ctypes.c_ulong(0))
            found += 1
    x11.XCloseDisplay(display)
    return found


def busy():
    """Seconds all processors of the machine have computed so far, for whomever."""
    with open("/proc/stat") as file:
        user, nice, system, _, _, *interrupts = map(int, file.readline().split()[1:8])
    return (user + nice + system + sum(interrupts)) / os.sysconf("SC_CLK_TCK")


class Session:
    """The homeserver and the app, both on copies of `state`, until the end of the block."""

    def __init__(self, options, seed, profile=None, sampled=False, proxied=False):
        self.options, self.sampled, self.children = options, sampled, []
        self.proxy = None
        self.work = os.path.join(options.out, "work")
        shutil.rmtree(self.work, ignore_errors=True)
        os.makedirs(self.work)
        self.server = os.path.join(self.work, "homeserver")
        shutil.copytree(seed, self.server)
        # Its configuration names its folder.
        with open(f"{self.server}/homeserver.yaml") as file:
            old = os.path.dirname(json.load(file)["pid_file"])
        for path in glob.glob(f"{self.server}/*.yaml"):
            with open(path) as file:
                text = file.read()
            if proxied:
                text = text.replace(f'"port": {homeserver.PORT}', f'"port": {homeserver.PORT + 1}')
            with open(path, "w") as file:
                file.write(text.replace(old, self.server))
        if proxied:
            self.proxy = flood.Proxy(homeserver.PORT, homeserver.PORT + 1)
        self.profile = os.path.join(self.work, "profile")
        if profile:
            shutil.copytree(profile, self.profile)
        else:
            os.makedirs(self.profile)
            with open(f"{self.profile}/settings.json", "w") as file:
                json.dump({"matrix_intro_seen": True, "theme_mode": "dark", "settings_sync": False,
                           "sync_settings": False}, file)
            with open(f"{self.profile}/onboarding.json", "w") as file:
                json.dump({"done": True}, file)
        with open(f"{seed}/seeded.json") as file:
            self.seeded = json.load(file)

    def child(self, command, log=None, **options):
        out = open(f"{self.work}/{log}", "w") if log else subprocess.DEVNULL
        child = subprocess.Popen(command, start_new_session=True, stdout=out,
                                 stderr=subprocess.STDOUT, **options)
        self.children.append(child)
        return child

    def __enter__(self):
        try:
            self.start()
        except BaseException:
            self.__exit__()
            raise
        return self

    def start(self):
        self.child([self.options.python, f"{HERE}/homeserver.py", self.server, "run"], "server.log")
        self.child(["Xvfb", DISPLAY, "-screen", "0", f"{SIZE[0]}x{SIZE[1]}x24", "-nolisten", "tcp"])
        runtime = f"{self.work}/runtime"
        os.makedirs(runtime, mode=0o700)
        bus = f"unix:path={runtime}/bus"
        self.child(["dbus-daemon", "--session", "--nofork", f"--address={bus}"])
        port = homeserver.PORT + bool(self.proxy)
        versions = f"http://127.0.0.1:{port}/_matrix/client/versions"
        until("the homeserver", lambda: urllib.request.urlopen(versions, timeout=2).read())
        environment = {
            **os.environ, "DISPLAY": DISPLAY, "WAYLAND_DISPLAY": "", "XDG_RUNTIME_DIR": runtime,
            "DBUS_SESSION_BUS_ADDRESS": bus, "VK_ICD_FILENAMES": self.options.vulkan,
            "LP_NUM_THREADS": str(self.options.render_threads),
            "DIDDY_PROFILE_DIR": self.profile, "DIDDY_LOG_DIR": f"{self.work}/log",
            "DIDDY_NO_UPDATE_CHECK": "1", "DIDDY_TEST_CONTROL": str(CONTROL),
            "DIDDY_TEST_CPU_PROFILE": "1" if self.sampled else "",
        }
        self.app = self.child([self.options.binary], "app.log", env=environment)
        def answers():
            if self.app.poll() is not None:
                raise RuntimeError(f"the app ended, see {self.work}/app.log")
            return control("ping")
        self.pid = until("the app", answers, every=.02)["pid"]
        until("the window", focus, every=.02)

    def __exit__(self, *_):
        for child in reversed(self.children):
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(15)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()

        if self.proxy:
            self.proxy.shutdown()
            self.proxy.server_close()
            self.proxy = None

    def quit(self):
        control("quit")
        self.app.wait(30)

    def processor(self):
        """Milliseconds of processor time so far, by kind of thread."""
        used = collections.Counter()
        with open(f"/proc/{self.pid}/comm") as file:
            own = file.read().strip()
        for task in glob.glob(f"/proc/{self.pid}/task/*"):
            try:
                with open(f"{task}/comm") as file:
                    name = file.read().strip()
                with open(f"{task}/schedstat") as file:
                    time_ns = int(file.read().split()[0])
            except OSError:
                continue
            group = flame.group(self.pid, own, int(os.path.basename(task)), name)
            used[group] += time_ns / 1e6
        return used

    def memory(self):
        """MB resident, and what of it belongs to this process alone."""
        found = {}
        with open(f"/proc/{self.pid}/smaps_rollup") as file:
            for line in file:
                name, _, value = line.partition(":")
                if name in ("Rss", "Private_Dirty", "Private_Clean", "Swap"):
                    found[name.lower()] = round(int(value.split()[0]) / 1000, 1)
        return found

    def settle(self, quiet=3, timeout=90):
        """Waits until next to nothing was drawn for a while. Returns how long that took."""
        began, last = time.time(), time.time()
        drawn = collections.deque([CARET + 1], maxlen=4)
        while time.time() - last < quiet:
            drawn.append(len(control("frames")["frames"]))
            # Of the last second.
            if sum(drawn) > CARET:
                last = time.time()
            if time.time() - began > timeout:
                return None
            time.sleep(.25)
        return round(last - began, 2)


class Run:
    """Notes one run of a scenario under O/runs."""

    def __init__(self, session, name, number, started=False):
        self.session, self.sampled = session, session.sampled
        self.stem = os.path.join(session.options.out, "runs", f"{name}.{number}")
        os.makedirs(os.path.dirname(self.stem), exist_ok=True)
        # What a start did is recorded from its beginning.
        self.started = started
        self.more = {}

    def __enter__(self):
        if not self.started:
            control("frames")
            if self.sampled:
                control("cpu_profile_start")
        self.before = collections.Counter() if self.started else self.session.processor()
        self.began, self.busy = time.time(), busy()
        return self

    def __exit__(self, kind, *_):
        if kind:
            return
        took = time.time() - self.began
        machine = (busy() - self.busy) / took
        used = self.session.processor()
        recorded = control("frames")
        if self.sampled:
            path = f"{self.stem}.samples"
            recorded["samples"] = control("cpu_profile_stop", path=path)
        recorded["seconds"] = took
        # Tells a run that others disturbed.
        recorded["machine_cores_busy"] = machine
        # Threads that ended meanwhile are not in it.
        recorded["processor_ms"] = {
            group: round(time_ms - self.before[group], 1) for group, time_ms in used.items()
            if time_ms - self.before[group] >= .05}
        recorded.update(self.more)
        name = f"{self.stem}.json" if self.sampled else f"{self.stem}.plain.json"
        with open(name, "w") as file:
            json.dump(recorded, file)


def shown_rooms():
    return [room for room in control("status")["rooms"] if room["name"]]


def prepare(options):
    """The initial sync, `--runs` times; the last one goes on to become O/state if there is none."""
    last = options.first + options.runs - 1
    state = os.path.join(options.out, "state")
    for number in range(options.first, last + 1):
        with Session(options, options.seed, sampled=True) as session:
            seeded = session.seeded
            # The samples of the start before the sign-in are not of interest.
            control("cpu_profile_stop", path=f"{session.work}/unused")
            expected = homeserver.ROOMS - homeserver.SPACES
            with Run(session, "initial-sync", number) as run:
                control("login", homeserver=seeded["url"], user=seeded["user"],
                        password=seeded["password"])
                # Rarely: answering costs the main thread some 20 ms. The times are in the marks.
                until("all rooms", lambda: len(control("status")["rooms"]) >= expected, 300, 3)
                time.sleep(3)
            print("initial sync", number, flush=True)
            if number < last or os.path.exists(state):
                continue
            # What someone has who used it yesterday: some rooms visited, own encrypted messages.
            session.settle()
            for room in seeded["encrypted"][:3]:
                control("open_room", room_id=room)
                for line in range(20):
                    control("send_message", room_id=room, body=f"Secret number {line}")
            for room in (seeded["large"], *seeded["rooms"][100:110], seeded["busy"]):
                control("open_room", room_id=room)
                time.sleep(1)
            time.sleep(10)
            session.settle()
            session.quit()
            session.__exit__()
            shutil.copytree(session.server, f"{state}/homeserver")
            shutil.copytree(session.profile, f"{state}/profile")
            if os.path.exists(f"{session.work}/log"):
                shutil.copytree(f"{session.work}/log", f"{options.out}/runs/prepare-log",
                                dirs_exist_ok=True)


def measure(options):
    for number in range(options.first, options.first + options.runs):
        for sampled in (True, False):
            if sampled and options.plain_only:
                continue
            wanted = options.only if sampled else [
                name for name in options.only if name in ("start", "switch", "scroll", "type")]
            if set(wanted) - {"flood"}:
                one_session(options, number, wanted, sampled)
            if "flood" in wanted:
                flood_session(options, number)


def one_session(options, number, wanted, sampled):
    state = os.path.join(options.out, "state")
    with Session(options, f"{state}/homeserver", f"{state}/profile", sampled) as session:
        seeded = session.seeded
        pick = random.Random(number)
        with Run(session, "start", number, started=True) as run:
            # Long enough for the sync that follows the first messages.
            time.sleep(6)
            status = control("status")
            run.more = {"in_front": status["in_front"], "sync": status["sync"]}
        settled = session.settle()
        def note(text):
            print(f"run {number}{'' if sampled else ' (plain)'}: {text}", flush=True)
        note(f"started, {run.more}, settled after {settled}")
        if not sampled:
            time.sleep(20)
            memory = {"after_start": session.memory()}
        if "idle" in wanted:
            with Run(session, "idle", number) as run:
                run.more["settled_s"] = settled
                time.sleep(30)
            note("idle done")
        if "switch" in wanted:
            candidates = seeded["rooms"][:100] + seeded["rooms"][110:] + seeded["direct"]
            rooms = pick.sample(candidates, SWITCHES)
            for again in ("switch", "switch-again"):
                with Run(session, again, number):
                    for room in rooms:
                        control("open_room", room_id=room)
                        time.sleep(.6)
            note("switched")
            if not sampled:
                memory["after_switching"] = session.memory()
        if not sampled:
            with open(f"{options.out}/runs/memory.{number}.json", "w") as file:
                json.dump(memory, file)
            note(memory)
        middle = {"x": SIZE[0] * 6 // 10, "y": SIZE[1] // 2}
        if {"scroll", "type", "search"} & set(wanted):
            control("open_room", room_id=seeded["busy"])
            time.sleep(2)
            session.settle()
        if "scroll" in wanted:
            with Run(session, "scroll", number):
                for way in (120, -120):
                    control("scroll", dy=way, steps=400, every_ms=16, **middle)
            note("scrolled")
            session.settle()
        if "type" in wanted:
            with Run(session, "type", number):
                control("type", text=TEXT, every_ms=60)
                time.sleep(.5)
            if options.shots:
                shot(session, f"type.{number}")
            control("key", keystroke="ctrl-a")
            control("key", keystroke="backspace")
            note("typed")
            session.settle()
        if "search" in wanted:
            with Run(session, "search", number):
                for query in QUERIES:
                    control("key", keystroke="ctrl-k")
                    time.sleep(.3)
                    control("type", text=query, every_ms=60)
                    time.sleep(.3)
                    if options.shots and query == QUERIES[0]:
                        shot(session, f"search.{number}")
                    control("key", keystroke="escape")
                    time.sleep(.2)
            note("searched")
            session.settle()
        if "members" in wanted:
            control("open_room", room_id=seeded["large"])
            time.sleep(2)
            session.settle()
            for again in ("members", "members-again"):
                with Run(session, again, number):
                    control("members", show=True)
                    time.sleep(4)
                if options.shots:
                    shot(session, f"{again}.{number}")
                control("members", show=False)
                time.sleep(1)
            note("members shown")
        log = glob.glob(f"{session.work}/log/*") + [f"{session.work}/app.log"]
        keep = f"{options.out}/runs/log.{number}{'' if sampled else '.plain'}"
        os.makedirs(keep, exist_ok=True)
        for path in log:
            if os.path.isfile(path):
                shutil.copy(path, keep)
        session.quit()


def shot(session, name):
    """A picture of the window, to see that a scenario did what it says (needs ImageMagick)."""
    command = ["import", "-display", DISPLAY, "-window", "root",
               f"{session.options.out}/runs/{name}.png"]
    subprocess.run(command, check=False)


def flood_session(options, number, rate=50, seconds=20):
    """`rate` messages a second over 120 rooms, every tenth in the one that is open."""
    state = os.path.join(options.out, "state")
    with Session(options, f"{state}/homeserver", f"{state}/profile", True, proxied=True) as session:
        control("cpu_profile_stop", path=f"{session.work}/unused")
        seeded, pick = session.seeded, random.Random(number)
        rooms = pick.sample(seeded["rooms"], 120)
        people = {}
        for room in (*rooms, seeded["busy"]):
            path = f"/_matrix/client/v3/rooms/{room}/joined_members"
            joined = homeserver.request("GET", path, user=seeded["user"])["joined"]
            names = [who.split(":")[0][1:] for who in joined]
            people[room] = [name for name in names if name != seeded["user"]]
        messages = []
        for at in range(rate * seconds):
            room = seeded["busy"] if at % 10 == 0 else rooms[at % len(rooms)]
            messages.append((room, pick.choice(people[room]), homeserver.sentence(pick)))
        control("open_room", room_id=seeded["busy"])
        time.sleep(2)
        session.settle()
        with Run(session, "flood", number) as run:
            proxy, began = session.proxy, time.time()
            proxy.start(messages, rate)
            # Ends the request that waits for something to happen.
            homeserver.send(rooms[0], people[rooms[0]][0], {"msgtype": "m.text", "body": "Hi"})
            until("the messages", lambda: not proxy.left(), seconds * 3, .02)
            took = time.time() - began
            time.sleep(1)
            run.more["flood"] = {"sent": proxy.delivered, "seconds": round(took, 2),
                                 "answers": proxy.answers,
                                 "per_second": round(proxy.delivered / took, 1)}
        if options.shots:
            shot(session, f"flood.{number}")
        print(f"run {number}: {run.more}", flush=True)
        session.quit()


def part(values, share):
    """The value that `share` of `values` do not exceed (nearest rank)."""
    values = sorted(values)
    return values[max(0, -(-len(values) * share // 100) - 1)] if values else None


def spread(values):
    """Over the runs."""
    values = [value for value in values if value is not None]
    if not values:
        return None
    middle = sorted(values)[len(values) // 2] if len(values) % 2 else sum(
        sorted(values)[len(values) // 2 - 1:len(values) // 2 + 1]) / 2
    return {"median": round(middle, 2), "min": round(min(values), 2),
            "max": round(max(values), 2), "runs": len(values)}


def frame_numbers(run):
    """Milliseconds of the frames of a run."""
    frames = run["frames"]
    numbers = {"frames": len(frames), "frames_per_s": len(frames) / run["seconds"]}
    for name in ("draw", "present", "layout", "prepaint", "paint"):
        times = [frame[f"{name}_us"] / 1000 for frame in frames if f"{name}_us" in frame]
        for share in (50, 95, 99):
            numbers[f"{name}_p{share}_ms"] = part(times, share)
        numbers[f"{name}_max_ms"] = max(times, default=None)
    numbers["draw_total_ms"] = sum(frame["draw_us"] for frame in frames) / 1000
    late = sum(frame["draw_us"] > 16667 for frame in frames)
    numbers["draw_over_16ms_percent"] = 100 * late / len(frames) if frames else 0
    numbers["machine_cores_busy"] = run.get("machine_cores_busy")
    numbers["app_cores_busy"] = sum(run["processor_ms"].values()) / 1000 / run["seconds"]
    numbers["main_ms_per_s"] = run["processor_ms"].get("main", 0) / run["seconds"]
    others = sum(time for name, time in run["processor_ms"].items()
                 if name not in ("main", "unnamed") and not flame.RENDERER.match(name))
    numbers["background_ms_per_s"] = others / run["seconds"]
    numbers["tasks_total_ms"] = sum(task["total_us"] for task in run["tasks"]) / 1000
    numbers["longest_task_ms"] = max((t["longest_us"] for t in run["tasks"]), default=0) / 1000
    return numbers


def after(run, at):
    """When the first frame that began at or after `at` was on screen, or is not known."""
    for frame in run["frames"]:
        if frame["at"] + frame["draw_us"] >= at and "shown" in frame:
            return frame["shown"]
    return None


def marks(run, name):
    return [mark for mark in run["marks"] if mark["name"] == name]


def room_times(run):
    """Milliseconds from opening a room to its first messages, and to a screen full of them."""
    first, full, missing = [], [], 0
    opened = marks(run, "open_room")
    for number, mark in enumerate(opened):
        end = opened[number + 1]["at"] if number + 1 < len(opened) else float("inf")
        seen = [m for m in marks(run, "timeline")
                if m["key"] == mark["key"] and mark["at"] <= m["at"] < end and m["count"] > 0]
        if not seen:
            missing += 1
            continue
        shown = after(run, seen[0]["at"])
        if shown:
            first.append((shown - mark["at"]) / 1000)
        last = after(run, seen[-1]["at"])
        if last:
            full.append((last - mark["at"]) / 1000)
    return first, full, missing


def key_numbers(run):
    keys = marks(run, "key")
    typed = [key for key in keys if len(key["key"]) == 1 or key["key"] == "space"]
    shown = [(after(run, key["at"] + key["took_us"]), key["at"]) for key in typed]
    seen = [(end - at) / 1000 for end, at in shown if end]
    handled = [key["took_us"] / 1000 for key in typed]
    return {"keys": len(typed), "handler_p50_ms": part(handled, 50),
            "handler_p95_ms": part(handled, 95), "key_to_shown_p50_ms": part(seen, 50),
            "key_to_shown_p95_ms": part(seen, 95), "key_to_shown_p99_ms": part(seen, 99)}


def special(name, run):
    """What only this scenario has."""
    if name == "start":
        frames = run["frames"]
        rooms = next((m["at"] for m in marks(run, "rooms")), None)
        messages = next((m["at"] for m in marks(run, "timeline") if m["count"]), None)
        def ms(at):
            shown = after(run, at) if at is not None else None
            return shown / 1000 if shown else None
        # The very first is drawn without being presented.
        first = next((frame["shown"] for frame in frames if "shown" in frame), None)
        return {"first_frame_ms": first / 1000 if first else None,
                "room_list_ms": ms(rooms), "timeline_ms": ms(messages)}
    if name.startswith("switch"):
        first, full, missing = room_times(run)
        return {"first_messages_p50_ms": part(first, 50), "first_messages_p95_ms": part(first, 95),
                "last_change_p50_ms": part(full, 50), "last_change_p95_ms": part(full, 95),
                "never_shown": missing}
    if name.startswith("members"):
        asked = marks(run, "members")
        shown = [m for m in asked if "count" in m]
        end = after(run, shown[0]["at"]) if shown else None
        return {"list_shown_ms": (end - asked[0]["at"]) / 1000 if end else None,
                "rows": shown[-1]["count"] if shown else None}
    if name in ("type", "search"):
        return key_numbers(run)
    if name == "initial-sync":
        rooms, begun = marks(run, "rooms"), marks(run, "login")[0]["at"]
        most = max(mark["count"] for mark in rooms)
        all_there = next(mark["at"] for mark in rooms if mark["count"] == most)
        return {"first_rooms_ms": (after(run, rooms[0]["at"]) - begun) / 1000,
                "all_rooms_ms": (after(run, all_there) - begun) / 1000, "rooms": most}
    if name == "flood":
        return {"sent_per_second": run["flood"]["per_second"], "answers": run["flood"]["answers"]}
    return {}


def report(options):
    runs = collections.defaultdict(list)
    for path in sorted(glob.glob(f"{options.out}/runs/*.json")):
        name, _, kind = os.path.basename(path).partition(".")
        with open(path) as file:
            content = json.load(file)
        if name != "memory":
            name += " (without samples)" if kind.endswith("plain.json") else ""
        runs[name].append(content)
    metrics = {"commit": options.commit, "scenarios": {}}
    for name, all_of_it in sorted(runs.items()):
        if name == "memory":
            metrics["memory_mb"] = {
                when: {kind: spread([run[when][kind] for run in all_of_it])
                       for kind in all_of_it[0][when]}
                for when in all_of_it[0]}
            continue
        base = name.split(" ")[0]
        numbers = [{**special(base, run), **frame_numbers(run)} for run in all_of_it]
        metrics["scenarios"][name] = {
            "runs": len(all_of_it),
            "numbers": {key: spread([n[key] for n in numbers]) for key in numbers[0]},
            "processor_ms": {
                group: spread([run["processor_ms"].get(group, 0) for run in all_of_it])
                for group in sorted({g for run in all_of_it for g in run["processor_ms"]})},
            "lost": sum(run["lost"] for run in all_of_it),
            "tasks": merged(all_of_it, "tasks"), "views": merged(all_of_it, "views"),
            "actions": merged(all_of_it, "actions"), "inputs": merged(all_of_it, "inputs"),
        }
    with open(f"{options.out}/metrics.json", "w") as file:
        json.dump(metrics, file, indent=1)
    samples = collections.defaultdict(list)
    for path in sorted(glob.glob(f"{options.out}/runs/*.samples")):
        samples[os.path.basename(path).split(".")[0]].append(path)
    wanted = {f"{options.out}/{name}": paths for name, paths in samples.items()}
    for out, hot in flame.write_all(wanted):
        taken = hot["samples_by_thread"].get("main", 0)
        print(os.path.basename(out), taken, "samples of the main thread")


def merged(runs, kind):
    """The calls of all runs, per run on average, the dearest first."""
    added = {}
    for run in runs:
        for call in run[kind]:
            entry = added.setdefault(call["name"], [0, 0, 0])
            entry[0] += call["count"] / len(runs)
            entry[1] += call["total_us"] / len(runs) / 1000
            entry[2] = max(entry[2], call["longest_us"] / 1000)
    ordered = sorted(added.items(), key=lambda item: -item[1][1])[:25]
    return [{"name": name, "count": round(count, 1), "total_ms": round(total, 2),
             "longest_ms": round(longest, 2)} for name, (count, total, longest) in ordered]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("what", choices=("prepare", "measure", "report"))
    parser.add_argument("--binary", type=os.path.abspath)
    parser.add_argument("--seed", type=os.path.abspath, help="folder of homeserver.py")
    parser.add_argument("--out", type=os.path.abspath, required=True)
    parser.add_argument("--python", default=sys.executable, help="a Python with Synapse")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--first", type=int, default=0, help="number of the first run")
    parser.add_argument("--only", nargs="*", default=list(SCENARIOS), choices=SCENARIOS)
    parser.add_argument("--plain-only", action="store_true", help="only the runs without samples")
    parser.add_argument("--shots", action="store_true", help="also take pictures of the window")
    parser.add_argument("--commit", default="", help="written into metrics.json")
    parser.add_argument("--render-threads", type=int, default=8)
    parser.add_argument("--vulkan", default="/usr/share/vulkan/icd.d/lvp_icd.json")
    options = parser.parse_args()
    os.makedirs(options.out, exist_ok=True)
    # So that the blocks above still stop what they started.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("stopped"))
    {"prepare": prepare, "measure": measure, "report": report}[options.what](options)


if __name__ == "__main__":
    main()

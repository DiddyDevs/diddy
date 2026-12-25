"""Would iOS let Diddy run on behind another app? `background.py <device> <directory>`

XCTest keeps the apps it drives running, so this does without it: it starts Diddy, which has to be
signed in, and puts Safari in front, with "Stay Connected in the Background" and without. The
simulator never stops an app that may play sound in the background ("Ignoring suspend because this
process is simulated"), but the process manager of iOS decides as on a phone and logs it. So what
counts here is whether it decided to suspend Diddy.
"""

import json
import os
import re
import socket
import subprocess
import sys
import time

DEVICE, DIRECTORY = sys.argv[1:3]
APP = "app.diddy.ios"
PORT = 48123
BEHIND = 130


def simctl(*arguments, **environment):
    child = {f"SIMCTL_CHILD_{name}": value for name, value in environment.items()}
    command = ["xcrun", "simctl", *arguments]
    return subprocess.run(command, env=os.environ | child, timeout=120, capture_output=True, text=True)


def control(command, timeout=15, **arguments):
    with socket.create_connection(("127.0.0.1", PORT), timeout=5) as connection:
        connection.settimeout(timeout)
        connection.sendall((json.dumps({"cmd": command} | arguments) + "\n").encode())
        line = b""
        while not line.endswith(b"\n"):
            part = connection.recv(65536)
            if not part:
                raise OSError("closed")
            line += part
    return json.loads(line)


def answers():
    try:
        return control("ping")["ok"]
    except OSError:
        return False


def decided():
    """What the process manager of iOS made of Diddy since it left the screen, in order."""
    about = 'process == "runningboardd" AND eventMessage CONTAINS "Calculated state for app<app.diddy.ios"'
    log = simctl("spawn", DEVICE, "log", "show", "--last", f"{BEHIND + 20}s", "--style", "compact", "--predicate", about)
    states = []
    for state in re.findall(r"Calculated state for \S+: (\S+)", log.stdout):
        if states[-1:] != [state]:
            states.append(state)
    return states


def measure(stay):
    log = os.path.join(DIRECTORY, "app.log")
    launch = ("launch", "--terminate-running-process", DEVICE, APP)
    simctl(*launch, DIDDY_TEST_CONTROL=str(PORT), DIDDY_TEST_LOG=log)
    for _ in range(60):
        if answers() and control("status")["rooms"]:
            break
        time.sleep(1)
    else:
        sys.exit("Diddy did not start.")
    control("change_settings", values={"stay_connected": stay})
    time.sleep(3)
    simctl("launch", DEVICE, "com.apple.mobilesafari")
    time.sleep(BEHIND)
    states = decided()
    print(f"stay connected {stay}: iOS decided", " -> ".join(states), flush=True)
    simctl("io", DEVICE, "screenshot", os.path.join(DIRECTORY, f"background-stay-{stay}.png"))
    # In front again it goes on where it was.
    simctl("launch", DEVICE, APP)
    time.sleep(5)
    print(f"stay connected {stay}: in front again it", "answers" if answers() else "is dead", flush=True)
    # The last word counts: it keeps running until then, or it does not.
    return states[-1:] == ["running-suspended"] if states else None


without, staying = measure(False), measure(True)
print("iOS suspends Diddy without the setting:", without)
print("iOS suspends Diddy with the setting:", staying)
sys.exit(0 if without is True and staying is False else 1)

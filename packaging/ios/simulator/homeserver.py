"""A Matrix homeserver for the tests of the app in the simulator, on 127.0.0.1:8008.

`homeserver.py start <directory>` sets Synapse up there (it has to be installed for this Python),
starts it and leaves it running with some people and rooms. The users are ava, whom the app signs
in as, and mia, noah and zoe; the password of all is `diddy-test-pw`.
"""

import json
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

SERVER = "http://127.0.0.1:8008"
PASSWORD = "diddy-test-pw"
NAMES = {"ava": "Ava Laurent", "mia": "Mia Chen", "noah": "Noah Becker", "zoe": "Zoe Alvarez"}
FAST = {"per_second": 1000, "burst_count": 1000}
EXTRA = {
    "listeners": [
        {
            "port": 8008,
            "type": "http",
            "bind_addresses": ["127.0.0.1"],
            "resources": [{"names": ["client", "federation"], "compress": False}],
        }
    ],
    "enable_registration": True,
    "enable_registration_without_verification": True,
    "rc_message": FAST,
    "rc_registration": FAST,
    "rc_room_creation": FAST,
    "rc_login": {"address": FAST, "account": FAST, "failed_attempts": FAST},
    "rc_joins": {"local": FAST},
    "rc_invites": {"per_room": FAST, "per_user": FAST},
    "refreshable_access_token_lifetime": "24h",
    "suppress_key_server_warning": True,
    "trusted_key_servers": [],
}


def request(method, path, body=None, token=None):
    data = None if body is None else json.dumps(body).encode()
    call = urllib.request.Request(SERVER + path, data=data, method=method)
    call.add_header("Content-Type", "application/json")
    if token:
        call.add_header("Authorization", f"Bearer {token}")
    with urllib.request.urlopen(call, timeout=30) as answer:
        return json.loads(answer.read() or b"{}")


def start(directory):
    directory.mkdir(parents=True, exist_ok=True)
    config = directory / "homeserver.yaml"
    synapse = [sys.executable, "-m", "synapse.app.homeserver", "-c", str(config)]
    make = ["--server-name", "localhost", "--generate-config", "--report-stats", "no"]
    subprocess.run([*synapse, *make], cwd=directory, check=True)
    extra = directory / "extra.yaml"
    extra.write_text(json.dumps(EXTRA))  # JSON is YAML
    with (directory / "synapse.log").open("wb") as log:
        subprocess.Popen(
            [*synapse, "-c", str(extra)],
            cwd=directory,
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
    for _ in range(120):
        try:
            return request("GET", "/_matrix/client/versions")
        except (urllib.error.URLError, ConnectionError):
            time.sleep(0.5)
    sys.exit((directory / "synapse.log").read_text()[-4000:])


def register(user):
    body = {"username": user, "password": PASSWORD, "auth": {"type": "m.login.dummy"}}
    token = request("POST", "/_matrix/client/v3/register", body)["access_token"]
    profile = f"/_matrix/client/v3/profile/@{user}:localhost/displayname"
    request("PUT", profile, {"displayname": NAMES[user]}, token)
    return token


def room(tokens, creator, members, **options):
    body = {"invite": [f"@{user}:localhost" for user in members], **options}
    made = request("POST", "/_matrix/client/v3/createRoom", body, tokens[creator])["room_id"]
    for user in members:
        request("POST", f"/_matrix/client/v3/join/{urllib.parse.quote(made)}", {}, tokens[user])
    return made


def seed():
    tokens = {user: register(user) for user in NAMES}
    sent = 0

    def say(user, where, text):
        nonlocal sent
        sent += 1
        path = f"/_matrix/client/v3/rooms/{urllib.parse.quote(where)}/send/m.room.message/seed{sent}"
        request("PUT", path, {"msgtype": "m.text", "body": text}, tokens[user])

    studio = room(
        tokens,
        "ava",
        ["mia", "noah", "zoe"],
        name="Studio",
        topic="Everything that does not fit elsewhere",
        preset="private_chat",
    )
    for user, text in [
        ("zoe", "Morning! The new illustrations are in the shared folder."),
        ("ava", "They are gorgeous, thank you Zoe."),
        ("noah", "Can we still squeeze them into this release?"),
        ("mia", "I will swap them in this afternoon. Noah, could you have a look at it then?"),
        ("noah", "Sure 👍"),
    ]:
        say(user, studio, text)
    lounge = room(tokens, "mia", ["ava", "zoe"], name="Lounge", preset="private_chat")
    say("mia", lounge, "Coffee?")
    direct = {}
    for user, text in [("noah", "Lunch at one?"), ("mia", "Did you see the drafts?")]:
        chat = room(tokens, user, ["ava"], is_direct=True, preset="trusted_private_chat")
        say(user, chat, text)
        direct[f"@{user}:localhost"] = [chat]
    request("PUT", "/_matrix/client/v3/user/@ava:localhost/account_data/m.direct", direct, tokens["ava"])
    print("seeded", direct)


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] != "start":
        sys.exit(__doc__)
    start(Path(sys.argv[2]).resolve())
    seed()

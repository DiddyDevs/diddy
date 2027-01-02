#!/usr/bin/env python3
"""The homeserver of the performance scenarios: Synapse on 127.0.0.1 with one heavy account.

    homeserver.py <dir> init     writes its configuration to <dir>, which must be new
    homeserver.py <dir> run      runs it in the foreground
    homeserver.py <dir> seed     fills it, once, while it runs; writes <dir>/seeded.json

Needs `pip install matrix-synapse` in the Python that runs it. All data is made up, federation is
off, and it listens on the loopback interface only. Keep <dir>: a later measurement starts from a
copy of the same state.
"""

import concurrent.futures
import json
import os
import random
import struct
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import zlib

PORT = int(os.environ.get("DIDDY_PERF_PORT", "8128"))
URL = f"http://127.0.0.1:{PORT}"
TOKEN = "perf-application-service"
PASSWORD = "diddy-perf-password"
OWNER = "ava"

ROOMS, SPACES, DIRECT, ENCRYPTED = 400, 15, 60, 8
LARGE_ROOM_MEMBERS, BUSY_ROOM_MESSAGES, PEOPLE = 3000, 5200, 160


def init(folder):
    os.makedirs(folder)
    service = {
        "id": "perf", "url": None, "as_token": TOKEN, "hs_token": "unused",
        "sender_localpart": "perf-service", "rate_limited": False,
        "namespaces": {"users": [{"exclusive": False, "regex": "@.*"}]},
    }
    plenty = {"per_second": 100000, "burst_count": 100000}
    config = {
        "server_name": "localhost",
        "pid_file": f"{folder}/homeserver.pid",
        "listeners": [{"bind_addresses": ["127.0.0.1"], "port": PORT, "type": "http", "tls": False,
                       "resources": [{"names": ["client"], "compress": False}]}],
        "database": {"name": "sqlite3", "args": {"database": f"{folder}/homeserver.db"}},
        "media_store_path": f"{folder}/media",
        "signing_key_path": f"{folder}/signing.key",
        "log_config": f"{folder}/log.yaml",
        "report_stats": False,
        "macaroon_secret_key": "perf", "form_secret": "perf",
        "registration_shared_secret": "perf",
        "enable_registration": True, "enable_registration_without_verification": True,
        "app_service_config_files": [f"{folder}/service.yaml"],
        "federation_domain_whitelist": [], "trusted_key_servers": [],
        "suppress_key_server_warning": True,
        "experimental_features": {"msc4186_enabled": True, "msc3266_enabled": True},
        "presence": {"enabled": False},
        "refreshable_access_token_lifetime": "1000w",
        "caches": {"global_factor": 4.0},
        "rc_message": plenty, "rc_registration": plenty, "rc_room_creation": plenty,
        "rc_joins": {"local": plenty}, "rc_joins_per_room": plenty,
        "rc_login": {"address": plenty, "account": plenty, "failed_attempts": plenty},
        "rc_invites": {"per_room": plenty, "per_user": plenty, "per_issuer": plenty},
    }
    log = {"version": 1, "handlers": {"file": {"class": "logging.FileHandler",
                                               "filename": f"{folder}/homeserver.log"}},
           "root": {"level": "WARNING", "handlers": ["file"]}}
    # JSON is YAML.
    for name, content in (("homeserver", config), ("service", service), ("log", log)):
        with open(f"{folder}/{name}.yaml", "w") as file:
            json.dump(content, file, indent=1)
    command = [sys.executable, "-m", "synapse.app.homeserver", "-c", f"{folder}/homeserver.yaml"]
    os.execv(sys.executable, [*command, "--generate-keys"])


def run(folder):
    from synapse.app.homeserver import main
    from synapse.storage.engines.sqlite import Sqlite3Engine

    # Nothing here has to survive a power failure, and waiting for the disk is most of the work.
    connected = Sqlite3Engine.on_new_connection
    def without_waiting(engine, connection):
        connected(engine, connection)
        connection.execute("PRAGMA synchronous = OFF;")
    Sqlite3Engine.on_new_connection = without_waiting
    sys.argv[1:] = ["-c", f"{folder}/homeserver.yaml"]
    main()


def request(method, path, body=None, user=None, token=TOKEN, raw=None, **query):
    if user:
        query["user_id"] = f"@{user}:localhost"
    url = f"{URL}{path}?{urllib.parse.urlencode(query)}" if query else URL + path
    data = raw if raw is not None else json.dumps(body or {}).encode()
    call = urllib.request.Request(url, data=None if method == "GET" else data, method=method)
    if token:
        call.add_header("Authorization", f"Bearer {token}")
    call.add_header("Content-Type", "image/png" if raw is not None else "application/json")
    try:
        with urllib.request.urlopen(call, timeout=120) as reply:
            return json.load(reply)
    except urllib.error.HTTPError as err:
        raise RuntimeError(f"{method} {path}: {err.code} {err.read()[:300]}") from None


_sent = iter(range(10**9))
_sent_lock = threading.Lock()


def send(room, user, content, kind="m.room.message", at=None):
    with _sent_lock:
        number = next(_sent)
    path = (f"/_matrix/client/v3/rooms/{urllib.parse.quote(room)}/send/{kind}"
            f"/{os.getpid()}-{time.time_ns()}-{number}")
    query = {"ts": at} if at else {}
    return request("PUT", path, content, user, **query)["event_id"]


def state(room, kind, key, content, user=OWNER):
    room, key = urllib.parse.quote(room), urllib.parse.quote(key)
    request("PUT", f"/_matrix/client/v3/rooms/{room}/state/{kind}/{key}", content, user)


def png(width, height, seed):
    """A soft gradient with a few blocks: about as hard to decode as a screenshot."""
    pick = random.Random(seed)
    low, high = ([pick.randrange(256) for _ in range(3)] for _ in range(2))
    blocks = [(pick.randrange(width), pick.randrange(height), pick.randrange(20, width // 3),
               pick.randrange(20, height // 3), bytes(pick.randrange(256) for _ in range(3)))
              for _ in range(12)]
    rows = bytearray()
    for y in range(height):
        part = y / height
        color = bytes(int(a + (b - a) * part) for a, b in zip(low, high))
        row = bytearray(color * width)
        for left, top, wide, high_, fill in blocks:
            if top <= y < top + high_:
                right = min(width, left + wide)
                row[left * 3:right * 3] = fill * (right - left)
        rows += b"\0" + row
    def chunk(name, data):
        check = zlib.crc32(name + data)
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", check)
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"IDAT", zlib.compress(bytes(rows), 6)) + chunk(b"IEND", b""))


def upload(width, height, seed):
    raw = png(width, height, seed)
    uri = request("POST", "/_matrix/media/v3/upload", raw=raw, user=OWNER)["content_uri"]
    return {"url": uri, "info": {"w": width, "h": height, "mimetype": "image/png",
                                 "size": len(raw)}}


FIRST = ("Ada Ben Cleo Dev Edda Finn Gwen Hugo Ines Jon Kira Liam Maya Nils Olga Paul Quinn Rosa "
         "Sven Tara Udo Vera Wim Xenia Yann Zoe").split()
LAST = "Abbott Berg Costa Dahl Evans Fischer Grant Hansen Ito Jansen Klein Lund Meyer".split()
WORDS = ("the build is green again and we can ship it today after lunch because nobody found a "
         "regression in the new layout while the old one still breaks on small screens so please "
         "have another look at the numbers before the meeting starts").split()
EMOJI = "👍 ❤️ 🎉 😂 🚀 👀 🔥 ✅".split()
CODE = ("fn main() {\n    let rooms = load(\"rooms.json\")?;\n    for room in rooms.iter() {\n"
        "        println!(\"{} has {} members\", room.name, room.members);\n    }\n}\n")


def sentence(pick, low=3, high=30):
    words = [pick.choice(WORDS) for _ in range(pick.randrange(low, high))]
    return " ".join(words).capitalize() + "."


def message(pick, people, sent, pictures):
    """One message of a room that people use: mostly text, now and then something richer."""
    kind = pick.random()
    body = sentence(pick)
    content = {"msgtype": "m.text", "body": body}
    def html(text, plain=None):
        content.update(format="org.matrix.custom.html", formatted_body=text, body=plain or body)
    if kind < .12:
        html(f"<p>{body} <strong>{sentence(pick, 2, 5)}</strong> <em>really</em> "
             f"<code>cargo build</code></p><ul><li>{sentence(pick)}</li>"
             f"<li>{sentence(pick)}</li></ul>")
    elif kind < .17:
        html(f"<p>{body}</p><pre><code class=\"language-rust\">{CODE}</code></pre>",
             f"{body}\n```rust\n{CODE}```")
    elif kind < .25:
        content["body"] = f"{body} https://example.org/pulls/{pick.randrange(900)}"
    elif kind < .33:
        who = pick.choice(people)
        html(f'<a href="https://matrix.to/#/@{who}:localhost">{who}</a> {body}', f"{who} {body}")
        content["m.mentions"] = {"user_ids": [f"@{who}:localhost"]}
    elif kind < .41:
        content["body"] = f"{body} {pick.choice(EMOJI)}{pick.choice(EMOJI)}"
    elif kind < .44:
        content["body"] = pick.choice(EMOJI) * 3
    elif kind < .47 and pictures:
        content = {"msgtype": "m.image", "body": "picture.png", **pick.choice(pictures)}
    if sent and pick.random() < .12:
        content["m.relates_to"] = {"m.in_reply_to": {"event_id": pick.choice(sent[-40:])}}
    return content


def fill(room, people, count, pick, pictures, threads=0):
    """`count` messages over the last month, with reactions, edits and `threads` threads."""
    now = int(time.time() * 1000)
    step = min(30 * 86400_000 // count, 3600_000)
    sent, writer = [], people[0]
    for number in range(count):
        at = now - (count - number) * step
        if pick.random() < .6:
            writer = pick.choice(people)
        content = message(pick, people, sent, pictures)
        event = send(room, writer, content, at=at)
        sent.append(event)
        if pick.random() < .15:
            for who in pick.sample(people, min(len(people), pick.randrange(1, 5))):
                relation = {"rel_type": "m.annotation", "event_id": event,
                            "key": pick.choice(EMOJI)}
                send(room, who, {"m.relates_to": relation}, "m.reaction", at + 1000)
        if pick.random() < .05 and "body" in content and content["msgtype"] == "m.text":
            new = {"msgtype": "m.text", "body": sentence(pick)}
            relation = {"rel_type": "m.replace", "event_id": event}
            send(room, writer, {**new, "body": "* " + new["body"], "m.new_content": new,
                                "m.relates_to": relation}, at=at + 2000)
        if threads and number % (count // threads) == count // threads // 2:
            for _ in range(pick.randrange(3, 12)):
                relation = {"rel_type": "m.thread", "event_id": event, "is_falling_back": True,
                            "m.in_reply_to": {"event_id": event}}
                send(room, pick.choice(people), {"msgtype": "m.text", "body": sentence(pick),
                                                 "m.relates_to": relation}, at=at + 3000)


def create(creator, name, members, **options):
    body = {"preset": "public_chat", "visibility": "private", "initial_state": [], **options}
    if name:
        body["name"] = name
    room = request("POST", "/_matrix/client/v3/createRoom", body, creator)["room_id"]
    for member in members:
        join(room, member)
    return room


def join(room, user):
    request("POST", f"/_matrix/client/v3/join/{urllib.parse.quote(room)}", {}, user)


def seed(folder):
    began = time.time()
    def log(text):
        print(f"[{time.time() - began:6.1f} s] {text}", flush=True)
    while True:
        try:
            request("GET", "/_matrix/client/versions")
            break
        except OSError:
            time.sleep(.5)
    request("POST", "/_matrix/client/v3/register",
            {"username": OWNER, "password": PASSWORD, "auth": {"type": "m.login.dummy"}},
            token=None)
    people = [f"{FIRST[i % 26].lower()}{i}" for i in range(PEOPLE)]
    crowd = [f"guest{i}" for i in range(LARGE_ROOM_MEMBERS - PEOPLE)]
    def register(user):
        request("POST", "/_matrix/client/v3/register",
                {"type": "m.login.application_service", "username": user, "inhibit_login": True})
    faces = [upload(128, 128, f"face{i}")["url"] for i in range(40)]
    pictures = [upload(1280, 720, f"picture{i}") for i in range(30)]
    def introduce(number, user):
        register(user)
        profile = f"/_matrix/client/v3/profile/@{user}:localhost"
        name = f"{FIRST[number % 26]} {LAST[number // 26 % 13]}"
        request("PUT", f"{profile}/displayname", {"displayname": name}, user)
        if number % 4:
            request("PUT", f"{profile}/avatar_url", {"avatar_url": faces[number % 40]}, user)
    with concurrent.futures.ThreadPoolExecutor(12) as pool:
        def each(what, *lists):
            return list(pool.map(what, *lists))
        each(introduce, range(len(people)), people)
        request("PUT", f"/_matrix/client/v3/profile/@{OWNER}:localhost/displayname",
                {"displayname": "Ava Laurent"}, OWNER)
        each(introduce, range(len(crowd)), crowd)
        log("users are there")

        def small(number):
            pick = random.Random(f"room{number}")
            members = pick.sample(people, pick.randrange(3, 12))
            topic = sentence(pick) if number % 3 else ""
            extra = {"topic": topic}
            if number % 2:
                face = {"type": "m.room.avatar", "state_key": "",
                        "content": {"url": faces[number % 40]}}
                extra["initial_state"] = [face]
            room = create(members[0], f"{pick.choice(WORDS)}-{pick.choice(WORDS)}-{number}",
                          [OWNER, *members[1:]], **extra)
            fill(room, members, pick.randrange(6, 30), pick, pictures)
            return room
        def direct(number):
            pick = random.Random(f"direct{number}")
            other = people[number]
            room = create(other, None, [], preset="trusted_private_chat", is_direct=True,
                          invite=[f"@{OWNER}:localhost"])
            join(room, OWNER)
            fill(room, [other, OWNER], pick.randrange(4, 30), pick, pictures)
            return room
        def secret(number):
            other = people[PEOPLE - 1 - number]
            encryption = {"type": "m.room.encryption", "state_key": "",
                          "content": {"algorithm": "m.megolm.v1.aes-sha2"}}
            return create(OWNER, f"secret-{number}", [other], initial_state=[encryption])
        def busy():
            pick = random.Random("busy")
            members = people[:120]
            room = create(members[0], "busy-room", [OWNER, *members[1:]],
                          topic="Everything that does not fit elsewhere")
            fill(room, members, BUSY_ROOM_MESSAGES, pick, pictures, threads=40)
            return room
        def large():
            room = create(people[0], "large-room", [OWNER, *people[1:], *crowd],
                          topic="A public room with a crowd")
            fill(room, people, 200, random.Random("large"), pictures)
            return room
        long = [pool.submit(busy), pool.submit(large)]
        others = ROOMS - SPACES - DIRECT - ENCRYPTED - 2
        direct_rooms = pool.map(direct, range(DIRECT))
        secrets = pool.map(secret, range(ENCRYPTED))
        rooms = each(small, range(others))
        direct_rooms, secrets = list(direct_rooms), list(secrets)
        log("rooms are there")
        request("PUT", f"/_matrix/client/v3/user/@{OWNER}:localhost/account_data/m.direct",
                {f"@{people[i]}:localhost": [room] for i, room in enumerate(direct_rooms)}, OWNER)
        def space(number):
            pick = random.Random(f"space{number}")
            face = {"type": "m.room.avatar", "state_key": "",
                    "content": {"url": faces[number]}}
            room = create(OWNER, f"{pick.choice(FIRST)}'s space {number}", [],
                          creation_content={"type": "m.space"}, initial_state=[face])
            # A third of the rooms is in no space.
            for child in rooms[number::SPACES][:others // SPACES * 2 // 3]:
                state(room, "m.space.child", child, {"via": ["localhost"]})
            return room
        spaces = each(space, range(SPACES))
        log("spaces are there")
        busy_room, large_room = (job.result() for job in long)
        log("the busy and the large room are there")
    with open(f"{folder}/seeded.json", "w") as file:
        json.dump({"url": URL, "user": OWNER, "password": PASSWORD, "busy": busy_room,
                   "large": large_room, "rooms": rooms, "direct": direct_rooms,
                   "encrypted": secrets, "spaces": spaces, "people": people}, file, indent=1)


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[2] not in ("init", "run", "seed"):
        sys.exit(__doc__)
    {"init": init, "run": run, "seed": seed}[sys.argv[2]](os.path.abspath(sys.argv[1]))

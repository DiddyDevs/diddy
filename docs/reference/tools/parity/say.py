"""Sends a message as a seeded user: `python3 say.py mia studio-chat "Hello"`.

Handy to check unread badges and live updates in both clients.
"""
import json, os, sys, time, urllib.request

HS = os.environ.get("DIDDY_HS", "http://localhost:8008")
user, room_name, body = sys.argv[1:4]


def req(method, path, payload=None, token=None):
    data = json.dumps(payload).encode() if payload is not None else None
    r = urllib.request.Request(HS + path, data=data, method=method)
    r.add_header("Content-Type", "application/json")
    if token:
        r.add_header("Authorization", "Bearer " + token)
    return json.loads(urllib.request.urlopen(r).read() or b"{}")


token = req("POST", "/_matrix/client/v3/login", {
    "type": "m.login.password",
    "identifier": {"type": "m.id.user", "user": user},
    "password": "diddy-test-pw",
})["access_token"]
try:
    for room in req("GET", "/_matrix/client/v3/joined_rooms", None, token)["joined_rooms"]:
        try:
            name = req("GET", f"/_matrix/client/v3/rooms/{room}/state/m.room.name/", None, token).get("name")
        except urllib.error.HTTPError:
            name = None
        if name == room_name:
            path = f"/_matrix/client/v3/rooms/{room}/send/m.room.message/s{time.time()}"
            print(req("PUT", path, {"msgtype": "m.text", "body": body}, token)["event_id"])
            break
    else:
        sys.exit(f"{user} is in no room named {room_name!r}")
finally:
    req("POST", "/_matrix/client/v3/logout", {}, token)

"""Seeds a local homeserver (server name `localhost`) for side-by-side screenshots.

Users ava, mia, noah, leo and zoe (password `diddy-test-pw`); rooms studio-chat with
formatting, a reply, a reaction and a thread; an encrypted room; a public room; an admin
room; DMs from mia and noah; the space "Northwind Studio" with four rooms. Log in as ava.
Run it once on an empty server: `python3 seed.py` (`DIDDY_HS` overrides the address).
"""
import json, os, urllib.request, time, sys
HS = os.environ.get("DIDDY_HS", "http://localhost:8008")
def req(method, path, body=None, token=None, quiet=False):
    data = json.dumps(body).encode() if body is not None else None
    r = urllib.request.Request(HS + path, data=data, method=method)
    r.add_header("Content-Type", "application/json")
    if token: r.add_header("Authorization", "Bearer " + token)
    try:
        with urllib.request.urlopen(r) as resp: return json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        if not quiet: print("ERR", method, path, e.code, e.read()[:300], file=sys.stderr)
        raise
users = {"ava": "Ava Laurent", "mia": "Mia Chen", "noah": "Noah Becker", "leo": "Leo Marino", "zoe": "Zoe Alvarez"}
tok = {}
for u, name in users.items():
    try:
        res = req("POST", "/_matrix/client/v3/register", {"username": u, "password": "diddy-test-pw", "auth": {"type": "m.login.dummy"}}, quiet=True)
    except Exception:
        res = req("POST", "/_matrix/client/v3/login", {"type": "m.login.password", "identifier": {"type": "m.id.user", "user": u}, "password": "diddy-test-pw"})
    tok[u] = res["access_token"]
    req("PUT", f"/_matrix/client/v3/profile/@{u}:localhost/displayname", {"displayname": name}, tok[u])
txn = [0]
def send(u, room, content, etype="m.room.message"):
    txn[0] += 1
    return req("PUT", f"/_matrix/client/v3/rooms/{room}/send/{etype}/t{time.time()}{txn[0]}", content, tok[u])["event_id"]
def text(u, room, body, html=None, extra=None):
    c = {"msgtype": "m.text", "body": body}
    if html: c.update({"format": "org.matrix.custom.html", "formatted_body": html})
    if extra: c.update(extra)
    return send(u, room, c)
def room(creator, name, topic=None, members=(), preset="private_chat", extra=None, direct=False):
    body = {"name": name, "preset": preset, "invite": [f"@{m}:localhost" for m in members]}
    if topic: body["topic"] = topic
    if direct: body["is_direct"] = True; body.pop("name")
    if extra: body.update(extra)
    rid = req("POST", "/_matrix/client/v3/createRoom", body, tok[creator])["room_id"]
    for m in members: req("POST", f"/_matrix/client/v3/join/{rid}", {}, tok[m])
    return rid
others = ["mia", "noah", "leo", "zoe"]
studio = room("ava", "studio-chat", "Everything that does not fit elsewhere", others)
room("ava", "secret-plans", None, ["mia"], extra={"initial_state": [{"type": "m.room.encryption", "state_key": "", "content": {"algorithm": "m.megolm.v1.aes-sha2"}}]})
room("mia", "Lounge", None, ["ava"], preset="public_chat")
admin = room("noah", "localhost Admin Room", None, ["ava"])
text("noah", admin, "Welcome to the admin room.")
# timeline content
text("zoe", studio, "Morning! Here are the new onboarding illustrations 🎨")
text("ava", studio, "These are gorgeous, Zoe. The warm palette fits the brand perfectly.")
q = text("noah", studio, "Agreed! Can we still squeeze them into 2.4?")
text("zoe", studio, "Assets are export-ready, engineering just needs to swap them in.", extra={"m.relates_to": {"m.in_reply_to": {"event_id": q}}})
text("leo", studio, "I can do that this afternoon. Mia, could you review the PR?")
e = text("mia", studio, "On it. Standup in ten, same voice room as always 🎧")
for u in ("ava", "leo"):
    send(u, studio, {"m.relates_to": {"rel_type": "m.annotation", "event_id": e, "key": "👍"}}, "m.reaction")
text("ava", studio, "Formatting check: **bold** *italic* `code` and a [link](https://example.org)",
     "Formatting check: <strong>bold</strong> <em>italic</em> <code>code</code> and a <a href=\"https://example.org\">link</a>")
text("noah", studio, "> a quoted line\n\n- one\n- two\n\n```\nfn main() {}\n```",
     "<blockquote>\n<p>a quoted line</p>\n</blockquote>\n<ul>\n<li>one</li>\n<li>two</li>\n</ul>\n<pre><code>fn main() {}\n</code></pre>\n")
root = text("mia", studio, "Thread starter: who owns the release checklist?")
text("leo", studio, "I can take it.", extra={"m.relates_to": {"rel_type": "m.thread", "event_id": root, "is_falling_back": True, "m.in_reply_to": {"event_id": root}}})
text("noah", studio, "Thanks Leo!", extra={"m.relates_to": {"rel_type": "m.thread", "event_id": root, "is_falling_back": True, "m.in_reply_to": {"event_id": root}}})
text("ava", studio, "Perfect. See you there ☕")
# DMs
for u in ("mia", "noah"):
    d = room(u, None, None, ["ava"], direct=True)
    text(u, d, f"Hey Ava, it's {users[u].split()[0]}!")
    acc = {f"@{u}:localhost": [d]}
    cur = {}
    try: cur = req("GET", "/_matrix/client/v3/user/@ava:localhost/account_data/m.direct", None, tok["ava"], quiet=True)
    except Exception: pass
    cur.update(acc)
    req("PUT", "/_matrix/client/v3/user/@ava:localhost/account_data/m.direct", cur, tok["ava"])
# space
space = room("ava", "Northwind Studio", "Our studio space", others, extra={"creation_content": {"type": "m.space"}})
for n in ("general", "design", "music-lounge", "dev"):
    r = room("ava", n, "Everything that does not fit elsewhere" if n == "general" else None, others)
    req("PUT", f"/_matrix/client/v3/rooms/{space}/state/m.space.child/{r}", {"via": ["localhost"]}, tok["ava"])
    req("PUT", f"/_matrix/client/v3/rooms/{r}/state/m.space.parent/{space}", {"via": ["localhost"], "canonical": True}, tok["ava"])
    if n == "general":
        text("zoe", r, "Morning! Here are the new onboarding illustrations 🎨")
        text("ava", r, "These are gorgeous, Zoe.")
print(json.dumps({"studio": studio, "space": space}))

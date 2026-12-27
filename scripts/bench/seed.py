"""Fills the local throwaway homeserver: one account, many rooms with mixed messages, one big room, moving avatars."""
import json, random, urllib.request, urllib.parse, concurrent.futures as cf, sys, zlib, struct, subprocess, os, time
HS="http://127.0.0.1:8108"; random.seed(7); Q=urllib.parse.quote
def req(method, path, body=None, token=None, raw=None, ctype="application/json"):
    data = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
    for attempt in range(8):
        r = urllib.request.Request(HS+path, data=data, method=method, headers={"Content-Type": ctype})
        if token: r.add_header("Authorization", "Bearer "+token)
        try:
            with urllib.request.urlopen(r, timeout=60) as f: return json.load(f)
        except urllib.error.HTTPError as e:
            t=e.read()
            if e.code==429: time.sleep(.5*(attempt+1)); continue
            raise RuntimeError(f"{method} {path}: {e.code} {t[:600].decode()}")
def register(name):
    try: r=req("POST","/_matrix/client/v3/register",{"username":name,"password":"bench-pass"})
    except RuntimeError as e:
        s=json.loads(str(e).split(": 401 ",1)[1])["session"]
        r=req("POST","/_matrix/client/v3/register",{"username":name,"password":"bench-pass","auth":{"type":"m.login.registration_token","token":"diddy-e2e-token","session":s}})
    return r["user_id"], r["access_token"]
def png(c, n=96):
    rows=b"".join(b"\0"+bytes([(c[0]+x)%256 if k==0 else (c[k]+y)%256 for x in range(n) for k in range(3)]) for y in range(n))
    ch=lambda t,d: struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d))
    return b"\x89PNG\r\n\x1a\n"+ch(b"IHDR",struct.pack(">IIBBBBB",n,n,8,2,0,0,0))+ch(b"IDAT",zlib.compress(rows))+ch(b"IEND",b"")
def gif(i):
    f=f"/tmp/av{i}.gif"
    subprocess.run(["convert","-size","128x128","-delay",str(4+i)]+[x for k in range(16) for x in ("(",f"xc:hsl({(k*22+i*40)%360},70%,50%)","-fill","white","-draw",f"circle {20+k*6},64 {30+k*6},64",")")]+["-loop","0",f],check=True); return open(f,"rb").read()
def jpg(i,w=1600,h=1200):
    f=f"/tmp/ph{i}.jpg"
    subprocess.run(["convert","-size",f"{w}x{h}",f"plasma:hsl({i*37%360},60%,40%)-hsl({i*91%360},70%,70%)","-quality","88",f],check=True); return open(f,"rb").read()
def up(raw,t,ct): return req("POST","/_matrix/media/v3/upload?filename=f",raw=raw,token=t,ctype=ct)["content_uri"]
WORDS="the quick brown fox jumps over a lazy dog while matrix rooms fill with chatter about rust gpui rendering caches and latency".split()
EMO=["😀","🎉","👍","🚀","❤️","🤔"]
def text(n,rng=random): return " ".join(rng.choice(WORDS) for _ in range(n))
users=[register(n) for n in ["bench"]+[f"user{i}" for i in range(12)]]
print("users",flush=True)
for i,(u,t) in enumerate(users):
    m=up(gif(i),t,"image/gif") if i in (1,2,3) else up(png((i*19%256,i*47%256,i*83%256)),t,"image/png")
    req("PUT",f"/_matrix/client/v3/profile/{Q(u)}/avatar_url",{"avatar_url":m},t)
    req("PUT",f"/_matrix/client/v3/profile/{Q(u)}/displayname",{"displayname":f"Person {i}"},t)
me,mt=users[0]
ROOMS=int(sys.argv[1]); MSGS=int(sys.argv[2]); CROWD=int(sys.argv[3])
photos=[up(jpg(i),mt,"image/jpeg") for i in range(24)]; print("photos",flush=True)
def make(ix):
    rng=random.Random(ix); dm=ix%5==0; peers=users[1:] if not dm else [users[1+(ix//5)%12]]
    r=req("POST","/_matrix/client/v3/createRoom",{"name":None if dm else f"Room {ix:03d}","preset":"trusted_private_chat" if dm else "public_chat","is_direct":dm,"invite":[u for u,_ in peers] if dm else []},mt)["room_id"]
    if not dm and ix>=8: peers=peers[:4]
    for u,t in peers: req("POST",f"/_matrix/client/v3/join/{Q(r)}",{},t)
    n=MSGS if ix<8 else 25; prev=None
    for k in range(n):
        u,t=rng.choice(peers+[users[0]]); kind=k%12
        if kind==3:
            other=rng.choice(users)[0]; c={"msgtype":"m.text","body":f"{other}: {text(10,rng)}","format":"org.matrix.custom.html","formatted_body":f'<a href="https://matrix.to/#/{other}">{other}</a>: <strong>{text(4,rng)}</strong> <em>{text(5,rng)}</em> <code>let x = 1;</code> {text(30,rng)}'}
        elif kind==5: c={"msgtype":"m.text","body":"code","format":"org.matrix.custom.html","formatted_body":'<pre><code class="language-rust">'+"\n".join(f"fn f{j}(x: u32) -&gt; Option&lt;String&gt; {{ Some(format!(&quot;{{x}}&quot;)) }}" for j in range(12))+"</code></pre>"}
        elif kind==7: c={"msgtype":"m.image","body":"p.jpg","url":photos[(ix*5+k//12)%24],"info":{"w":1600,"h":1200,"mimetype":"image/jpeg","size":300000}}
        elif kind==9 and prev: c={"msgtype":"m.text","body":text(12,rng),"m.relates_to":{"m.in_reply_to":{"event_id":prev}}}
        elif kind==10: c={"msgtype":"m.text","body":text(8,rng)+" "+"".join(rng.choice(EMO) for _ in range(3))}
        else: c={"msgtype":"m.text","body":text(rng.randint(3,60),rng)}
        prev=req("PUT",f"/_matrix/client/v3/rooms/{Q(r)}/send/m.room.message/s{ix}-{k}",c,t)["event_id"]
        if k%9==4: req("PUT",f"/_matrix/client/v3/rooms/{Q(r)}/send/m.reaction/r{ix}-{k}",{"m.relates_to":{"rel_type":"m.annotation","event_id":prev,"key":rng.choice(EMO)}},mt)
    return r,dm,peers[0][0]
with cf.ThreadPoolExecutor(6) as ex: made=list(ex.map(make,range(ROOMS)))
print("rooms",flush=True)
direct={}
for r,dm,p in made:
    if dm: direct.setdefault(p,[]).append(r)
req("PUT",f"/_matrix/client/v3/user/{Q(me)}/account_data/m.direct",direct,mt)
big=made[1][0]
def crowd(i):
    u,t=register(f"crowd{i}"); req("PUT",f"/_matrix/client/v3/profile/{Q(u)}/displayname",{"displayname":f"{random.choice(WORDS).title()} Crowd {i}"},t); req("POST",f"/_matrix/client/v3/join/{Q(big)}",{},t)
with cf.ThreadPoolExecutor(4) as ex: list(ex.map(crowd,range(CROWD)))
json.dump({"rooms":[r for r,_,_ in made],"users":users},open("seeded.json","w")); print("seeded",len(made))

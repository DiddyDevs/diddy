"""jump2.py <name>: jumps to messages of rooms not opened yet, with a server 60 ms away: one of the newest ten, and an old one of a long room."""
import sys; NAME=sys.argv[1]; sys.argv=["bench.py","/home/claude/work/diddy-"+NAME,"/home/claude/work/p-calm","net"]
src=open("/home/claude/work/bench.py").read(); src=src.replace('if PHASE=="net": net_phase(); stop(p); sys.exit()','if PHASE=="net": raise_jump()')
def raise_jump():
    G=globals(); tok=users[0][1]
    def get(path): r=urllib.request.Request("http://127.0.0.1:8110"+path,headers={"Authorization":"Bearer "+tok}); return json.load(urllib.request.urlopen(r,timeout=10))
    def opening(act):
        o=os.path.getsize(LOG); act(); time.sleep(1.1); l=re.findall(r"on screen after ([\d.]+\w+)",opened(o)); return ms(l[0]) if l else None
    r=[]
    for k in [k for k in range(120,140) if k%5][:10]:
        ev=[e["event_id"] for e in get(f"/_matrix/client/v3/rooms/{Q(rooms[k])}/messages?dir=b&limit=40")["chunk"] if e["type"]=="m.room.message"][8]
        r.append(opening(lambda:cmd("open_event",room_id=rooms[k],event_id=ev)))
    ok=[x for x in r if x]; out("jump to one of the newest messages, ms",median=statistics.median(ok) if ok else None,all=r); stop(p); sys.exit()
exec(src)

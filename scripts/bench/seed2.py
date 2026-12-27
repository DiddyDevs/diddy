"""Adds rooms for scen.py: "Pictures" (60 photos of their own), "Long" (3,000 messages)."""
import json,sys,concurrent.futures as cf,subprocess,random
src=open("seed.py").read().split("users=[register")[0]; exec(src)
s=json.load(open("seeded.json")); users=s["users"]; me,mt=users[0]
def room(name):
    r=req("POST","/_matrix/client/v3/createRoom",{"name":name,"preset":"public_chat"},users[1][1])["room_id"]
    for u,t in users[:1]+users[2:5]: req("POST",f"/_matrix/client/v3/join/{Q(r)}",{},t)
    return r
if "pictures" not in s:
    r=room("Pictures")
    for i in range(60):
        f=f"/tmp/pic{i}.jpg"; subprocess.run(["convert","-size","2400x1800",f"plasma:hsl({i*37%360},60%,40%)-hsl({i*91%360},70%,70%)","-quality","88",f],check=True)
        t=users[1+i%4][1]; raw=open(f,"rb").read(); m=up(raw,t,"image/jpeg")
        req("PUT",f"/_matrix/client/v3/rooms/{Q(r)}/send/m.room.message/p{i}",{"msgtype":"m.image","body":f"p{i}.jpg","url":m,"info":{"w":2400,"h":1800,"mimetype":"image/jpeg","size":len(raw)}},t)
    s["pictures"]=r; json.dump(s,open("seeded.json","w")); print("pictures",len(raw))
if "long" not in s:
    r=room("Long")
    for i in range(3000):
        t=users[1+i%4][1]; req("PUT",f"/_matrix/client/v3/rooms/{Q(r)}/send/m.room.message/l{i}",{"msgtype":"m.text","body":f"{i} "+text(3+i*7%40)},t)
    s["long"]=r; json.dump(s,open("seeded.json","w")); print("long")
